//! Compiles icon sources to `brand/generated/icons.rs`.

use crate::svg::{self, Paint, Point, Shape, Subpath};
use std::fmt::Write;
use std::fs;
use std::path::Path;

const UNITS: f64 = synordel_gfx::icon::UNITS as f64;

/// Contours of one role, outer ones clockwise on screen, holes against it.
type Layer = (bool, Vec<Vec<Point>>);

fn area(points: &[Point]) -> f64 {
    let pairs = points.iter().zip(points.iter().cycle().skip(1));
    pairs.map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>() / 2.0
}

fn inside(p: Point, polygon: &[Point]) -> bool {
    let pairs = polygon.iter().zip(polygon.iter().cycle().skip(1));
    pairs
        .filter(|(a, b)| {
            (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) / (b.1 - a.1) * (b.0 - a.0)
        })
        .count()
        % 2
        == 1
}

fn orient(mut points: Vec<Point>, clockwise: bool) -> Vec<Point> {
    if (area(&points) > 0.0) != clockwise {
        points.reverse();
    }
    points
}

/// Points offset to the left of the travel direction by `d`, mitred.
fn offset(line: &Subpath, d: f64) -> Vec<Point> {
    let points = &line.points;
    let n = points.len();
    let normal = |a: Point, b: Point| {
        let (x, y) = (b.0 - a.0, b.1 - a.1);
        let len = x.hypot(y);
        (y / len * d, -x / len * d)
    };
    (0..n)
        .map(|i| {
            let before = (i > 0 || line.closed).then(|| normal(points[(i + n - 1) % n], points[i]));
            let after = (i + 1 < n || line.closed).then(|| normal(points[i], points[(i + 1) % n]));
            let (a, b) = (before.or(after).unwrap(), after.or(before).unwrap());
            // Intersection of both offset lines.
            let k = d * d / (d * d + a.0 * b.0 + a.1 * b.1) * 2.0;
            let mid = ((a.0 + b.0) / 2.0 * k, (a.1 + b.1) / 2.0 * k);
            (points[i].0 + mid.0, points[i].1 + mid.1)
        })
        .collect()
}

fn stroke(line: &Subpath, width: f64, square: bool) -> Vec<Vec<Point>> {
    let mut line = line.clone();
    if !line.closed && square {
        let n = line.points.len();
        let extend = |from: Point, end: Point| {
            let (x, y) = (end.0 - from.0, end.1 - from.1);
            let k = width / 2.0 / x.hypot(y);
            (end.0 + x * k, end.1 + y * k)
        };
        let (first, last) = (
            extend(line.points[1], line.points[0]),
            extend(line.points[n - 2], line.points[n - 1]),
        );
        (line.points[0], line.points[n - 1]) = (first, last);
    }
    let (left, mut right) = (offset(&line, width / 2.0), offset(&line, -width / 2.0));
    if line.closed {
        let (outer, inner) = if area(&left).abs() > area(&right).abs() {
            (left, right)
        } else {
            (right, left)
        };
        vec![orient(outer, true), orient(inner, false)]
    } else {
        right.reverse();
        vec![orient([left, right].concat(), true)]
    }
}

fn contours(shape: &Shape) -> Vec<Vec<Point>> {
    match shape.paint {
        Paint::Stroke { width, square } => shape
            .subpaths
            .iter()
            .flat_map(|line| stroke(line, width, square))
            .collect(),
        Paint::Fill { even_odd } => shape
            .subpaths
            .iter()
            .enumerate()
            .map(|(i, own)| {
                let around = shape.subpaths.iter().enumerate();
                let depth = around
                    .filter(|(j, o)| *j != i && inside(own.points[0], &o.points))
                    .count();
                orient(own.points.clone(), !even_odd || depth % 2 == 0)
            })
            .collect(),
    }
}

fn layers(shapes: &[Shape]) -> Vec<Layer> {
    let mut layers: Vec<Layer> = Vec::new();
    for shape in shapes {
        match layers.last_mut().filter(|l| l.0 == shape.accent) {
            Some(layer) => layer.1.extend(contours(shape)),
            None => layers.push((shape.accent, contours(shape))),
        }
    }
    layers
}

/// Source files with their icon names, sorted by name.
fn sources(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut found = Vec::new();
    for folder in ["dark", "new"] {
        let folder = root.join("brand/icons").join(folder);
        for entry in fs::read_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().is_some_and(|e| e == "svg") {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                found.push((name, fs::read_to_string(&path).map_err(|e| e.to_string())?));
            }
        }
    }
    found.sort();
    if let Some(twice) = found.windows(2).find(|w| w[0].0 == w[1].0) {
        return Err(format!("two icons named {}", twice[0].0));
    }
    Ok(found)
}

pub fn generate(root: &Path) -> Result<(), String> {
    let mut index = String::new();
    let mut data: Vec<i16> = Vec::new();
    let mut lines = String::new();
    let icons = sources(root)?;
    for (name, source) in &icons {
        let (shapes, size) = svg::parse(source).map_err(|e| format!("{name}: {e}"))?;
        if size != (24.0, 24.0) {
            return Err(format!("{name}: not on the 24 unit grid"));
        }
        let start = data.len();
        for (accent, contours) in layers(&shapes) {
            data.push(accent as i16 | (contours.len() as i16) << 1);
            for points in contours {
                data.push(points.len() as i16);
                for (x, y) in points {
                    if !(-0.6..=24.6).contains(&x) || !(-0.6..=24.6).contains(&y) {
                        return Err(format!("{name}: point {x},{y} is outside the grid"));
                    }
                    data.extend([(x * UNITS).round() as i16, (y * UNITS).round() as i16]);
                }
            }
        }
        let len = data.len() - start;
        writeln!(index, "    (\"{name}\", {start}, {len}),").unwrap();
        let numbers: Vec<String> = data[start..].iter().map(i16::to_string).collect();
        writeln!(lines, "    // {name}\n    {},", numbers.join(", ")).unwrap();
    }
    let text = format!(
        "// Generated by `cargo run -p synordel-assets -- icons` from brand/icons. Do not edit.\n\n\
         /// Name, start and length in `DATA`.\n\
         pub static INDEX: &[(&str, u16, u16)] = &[\n{index}];\n\n\
         #[rustfmt::skip]\n\
         pub static DATA: &[i16] = &[\n{lines}];\n"
    );
    let target = root.join("brand/generated/icons.rs");
    fs::write(&target, text).map_err(|e| e.to_string())?;
    println!(
        "brand/generated/icons.rs: {} icons, {} bytes of data",
        icons.len(),
        data.len() * 2
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(contours: &[Vec<Point>]) -> f64 {
        contours.iter().map(|c| area(c)).sum()
    }

    fn line(points: &[Point], closed: bool) -> Subpath {
        Subpath {
            points: points.to_vec(),
            closed,
        }
    }

    #[test]
    fn strokes_become_exact_outlines() {
        let bent = line(&[(4.0, 5.0), (12.0, 5.0), (12.0, 12.0)], false);
        assert!((total(&stroke(&bent, 2.0, false)) - 30.0).abs() < 1e-9);
        assert!((total(&stroke(&bent, 2.0, true)) - 34.0).abs() < 1e-9);
        let frame = line(&[(4.0, 4.0), (20.0, 4.0), (20.0, 20.0), (4.0, 20.0)], true);
        assert!((total(&stroke(&frame, 2.0, false)) - (18.0 * 18.0 - 14.0 * 14.0)).abs() < 1e-9);
        let chevron = line(&[(8.0, 4.0), (16.0, 12.0), (8.0, 20.0)], false);
        assert!((total(&stroke(&chevron, 2.0, false)) - 2.0 * 2.0 * 128f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn even_odd_holes_turn_around() {
        let square = |a: f64, b: f64| line(&[(a, a), (b, a), (b, b), (a, b)], true);
        let shape = Shape {
            accent: false,
            subpaths: vec![square(0.0, 10.0), square(2.0, 8.0)],
            paint: Paint::Fill { even_odd: true },
        };
        assert_eq!(total(&contours(&shape)), 100.0 - 36.0);
    }
}
