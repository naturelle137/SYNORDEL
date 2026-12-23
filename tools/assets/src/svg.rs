//! The SVG subset of the brand sources: `path` with straight lines and
//! `rect`, filled or stroked in the two icon colours. Anything else is an
//! error, which also enforces the icon grammar.

pub type Point = (f64, f64);

#[derive(Debug)]
pub struct Shape {
    pub accent: bool,
    pub subpaths: Vec<Subpath>,
    pub paint: Paint,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Subpath {
    pub points: Vec<Point>,
    pub closed: bool,
}

#[derive(Debug, PartialEq)]
pub enum Paint {
    Fill { even_odd: bool },
    Stroke { width: f64, square: bool },
}

struct Tag<'a> {
    name: &'a str,
    body: &'a str,
}

impl<'a> Tag<'a> {
    fn attr(&self, name: &str) -> Option<&'a str> {
        let mut rest = self.body;
        while let Some((key, after)) = rest.split_once("=\"") {
            let (value, after) = after.split_once('"')?;
            if key.trim() == name {
                return Some(value);
            }
            rest = after;
        }
        None
    }

    fn number(&self, name: &str) -> Result<f64, String> {
        let text = self
            .attr(name)
            .ok_or(format!("<{}> without {name}", self.name))?;
        text.parse()
            .map_err(|_| format!("{name}=\"{text}\" is no number"))
    }
}

/// Elements in order, closing tags and text left out.
fn tags(source: &str) -> impl Iterator<Item = Tag<'_>> {
    source
        .split('<')
        .skip(1)
        .filter(|t| !t.starts_with(['/', '?', '!']))
        .map(|t| {
            let body = t.split('>').next().unwrap_or(t).trim_end_matches('/');
            let (name, body) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
            Tag { name, body }
        })
}

/// Parses an icon. The second value is the `viewBox` size.
pub fn parse(source: &str) -> Result<(Vec<Shape>, Point), String> {
    let mut shapes = Vec::new();
    let mut size = None;
    for tag in tags(source) {
        let subpaths = match tag.name {
            "svg" => {
                let view = tag.attr("viewBox").ok_or("no viewBox")?;
                let numbers: Vec<f64> = view.split(' ').filter_map(|n| n.parse().ok()).collect();
                let [0.0, 0.0, w, h] = numbers[..] else {
                    return Err(format!("viewBox {view}"));
                };
                size = Some((w, h));
                continue;
            }
            "title" | "g" => continue,
            "path" => path(tag.attr("d").ok_or("path without d")?)?,
            "rect" => {
                let (x, y) = (tag.number("x")?, tag.number("y")?);
                let (w, h) = (tag.number("width")?, tag.number("height")?);
                let points = vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
                vec![Subpath {
                    points,
                    closed: true,
                }]
            }
            other => return Err(format!("<{other}> is not part of the subset")),
        };
        let stroke = tag.attr("stroke").filter(|s| *s != "none");
        let fill = tag.attr("fill").filter(|f| *f != "none");
        let (color, paint) = match (fill, stroke) {
            (Some(_), Some(_)) => return Err("fill and stroke on one element".into()),
            (fill, None) => (
                fill,
                Paint::Fill {
                    even_odd: tag.attr("fill-rule") == Some("evenodd"),
                },
            ),
            (None, stroke) => {
                if tag.attr("stroke-linejoin") != Some("miter") {
                    return Err("lines need stroke-linejoin=\"miter\"".into());
                }
                let square = match tag.attr("stroke-linecap") {
                    Some("square") => true,
                    Some("butt") | None => false,
                    Some(cap) => return Err(format!("line cap {cap}")),
                };
                (
                    stroke,
                    Paint::Stroke {
                        width: tag.number("stroke-width")?,
                        square,
                    },
                )
            }
        };
        let accent = match color {
            Some("#71ADF0") => true,
            // The mark inherits its colour from a group.
            Some("#F4F7FA") | None => false,
            Some(other) => return Err(format!("colour {other} has no role")),
        };
        shapes.push(Shape {
            accent,
            subpaths,
            paint,
        });
    }
    Ok((shapes, size.ok_or("no <svg>")?))
}

/// Path data with the commands M, L, H, V and Z, absolute or relative.
fn path(d: &str) -> Result<Vec<Subpath>, String> {
    let mut subpaths: Vec<Subpath> = Vec::new();
    let mut chars = d.char_indices().peekable();
    let (mut command, mut at) = (' ', (0.0, 0.0));
    loop {
        while chars
            .next_if(|c| c.1.is_whitespace() || c.1 == ',')
            .is_some()
        {}
        let Some(&(_, c)) = chars.peek() else { break };
        if c.is_ascii_alphabetic() {
            command = c;
            chars.next();
            if matches!(c, 'Z' | 'z') {
                let last = subpaths.last_mut().ok_or("Z without a subpath")?;
                last.closed = true;
                at = last.points[0];
                continue;
            }
        }
        let mut number = || -> Result<f64, String> {
            while chars
                .next_if(|c| c.1.is_whitespace() || c.1 == ',')
                .is_some()
            {}
            let start = chars.peek().map_or(d.len(), |c| c.0);
            chars.next_if(|c| matches!(c.1, '-' | '+'));
            let mut dot = false;
            while chars
                .next_if(|c| {
                    c.1.is_ascii_digit() || (c.1 == '.' && !core::mem::replace(&mut dot, true))
                })
                .is_some()
            {}
            let end = chars.peek().map_or(d.len(), |c| c.0);
            d[start..end]
                .parse()
                .map_err(|_| format!("bad number at {start} in \"{d}\""))
        };
        let base = if command.is_ascii_lowercase() {
            at
        } else {
            (0.0, 0.0)
        };
        at = match command.to_ascii_uppercase() {
            'M' | 'L' => (base.0 + number()?, base.1 + number()?),
            'H' => (base.0 + number()?, at.1),
            'V' => (at.0, base.1 + number()?),
            other => return Err(format!("path command {other} is outside the icon grammar")),
        };
        match command {
            'M' | 'm' => {
                subpaths.push(Subpath {
                    points: vec![at],
                    closed: false,
                });
                // Further pairs after a move are lines.
                command = if command == 'M' { 'L' } else { 'l' };
            }
            _ => subpaths
                .last_mut()
                .ok_or("path does not start with M")?
                .points
                .push(at),
        }
    }
    for subpath in &mut subpaths {
        if subpath.points.len() > 2 && subpath.points.first() == subpath.points.last() {
            subpath.points.pop();
            subpath.closed = true;
        }
    }
    Ok(subpaths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_path_forms_of_the_sources() {
        let expected = vec![
            Subpath {
                points: vec![(3.0, 3.0), (7.0, 3.0), (10.0, 6.0)],
                closed: true,
            },
            Subpath {
                points: vec![(1.0, 2.0), (1.0, 4.5)],
                closed: false,
            },
        ];
        assert_eq!(path("M3 3H7L10 6Z M1 2V4.5").unwrap(), expected);
        assert_eq!(path("m3,3h4l3 3z m-2-1v2.5").unwrap(), expected);
        assert_eq!(path("M3 3 7 3 10 6Z M1 2 1 4.5").unwrap(), expected);
        assert!(path("M0 0C1 1 2 2 3 3").is_err());
        assert!(path("L1 1").is_err() && path("M1 x").is_err() && path("Z").is_err());
    }

    #[test]
    fn rejects_what_the_grammar_forbids() {
        let wrap = |inner: &str| format!("<svg viewBox=\"0 0 24 24\">{inner}</svg>");
        assert!(parse(&wrap("<circle r=\"3\"/>")).is_err());
        assert!(parse(&wrap("<path d=\"M0 0H1\" fill=\"#FF0000\"/>")).is_err());
        let (shapes, size) = parse(&wrap(
            "<rect x=\"1\" y=\"2\" width=\"3\" height=\"4\" fill=\"#71ADF0\"/>",
        ))
        .unwrap();
        assert!(shapes[0].accent && size == (24.0, 24.0));
        assert_eq!(shapes[0].subpaths[0].points[2], (4.0, 6.0));
    }
}
