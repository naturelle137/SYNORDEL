//! Set of pixels as disjoint rectangles: damage lists and visible areas.

use crate::geom::Rect;
use alloc::vec::Vec;

/// Disjoint rectangles in no particular order. Because they never overlap,
/// translucent content can be drawn once per rectangle.
#[derive(Clone, Debug, Default)]
pub struct Region {
    rects: Vec<Rect>,
}

impl From<Rect> for Region {
    fn from(r: Rect) -> Self {
        let mut region = Self::new();
        region.add(r);
        region
    }
}

impl Region {
    /// More rectangles than this cost more than the pixels they save.
    pub const DAMAGE_LIMIT: usize = 16;

    pub const fn new() -> Self {
        Self { rects: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    pub fn clear(&mut self) {
        self.rects.clear();
    }

    pub fn bounds(&self) -> Rect {
        self.rects.iter().fold(Rect::EMPTY, |b, r| b.union(r))
    }

    pub fn area(&self) -> i64 {
        self.rects.iter().map(Rect::area).sum()
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.rects.iter().any(|r| r.contains(x, y))
    }

    pub fn intersects(&self, r: &Rect) -> bool {
        self.rects.iter().any(|own| own.intersects(r))
    }

    /// Adds exactly the pixels of `r`.
    pub fn add(&mut self, r: Rect) {
        if r.is_empty() || self.rects.iter().any(|own| own.contains_rect(&r)) {
            return;
        }
        self.subtract(&r);
        self.rects.push(r);
    }

    /// Adds `r` for redrawing: joins rectangles where that wastes little and
    /// keeps the list short. The region may grow beyond the exact pixels.
    pub fn add_damage(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        let mut r = r;
        // Joining grows `r`, which can make further rectangles worth joining.
        while let Some(i) = self.rects.iter().position(|own| {
            let joined = own.union(&r).area();
            let covered = own.area() + r.area() - own.intersect(&r).area();
            joined - covered <= covered / 4
        }) {
            r = r.union(&self.rects.swap_remove(i));
        }
        self.add(r);
        self.simplify(Self::DAMAGE_LIMIT);
    }

    /// Joins the cheapest pairs until at most `limit` rectangles are left.
    pub fn simplify(&mut self, limit: usize) {
        while self.rects.len() > limit.max(1) {
            let mut best = (i64::MAX, 0, 1);
            for i in 0..self.rects.len() {
                for j in i + 1..self.rects.len() {
                    let (a, b) = (&self.rects[i], &self.rects[j]);
                    let waste = a.union(b).area() - a.area() - b.area();
                    if waste < best.0 {
                        best = (waste, i, j);
                    }
                }
            }
            let b = self.rects.swap_remove(best.2);
            let mut joined = self.rects.swap_remove(best.1).union(&b);
            // Whatever the joined rectangle touches is swallowed as a whole;
            // cutting it up would lengthen the list again.
            while let Some(i) = self.rects.iter().position(|own| own.intersects(&joined)) {
                joined = joined.union(&self.rects.swap_remove(i));
            }
            self.rects.push(joined);
        }
    }

    pub fn subtract(&mut self, cut: &Rect) {
        if cut.is_empty() || !self.intersects(cut) {
            return;
        }
        let mut rest = Vec::with_capacity(self.rects.len() + 4);
        for r in self.rects.drain(..) {
            let hole = r.intersect(cut);
            if hole.is_empty() {
                rest.push(r);
                continue;
            }
            // Full-width bands above and below: long rows blend fastest.
            let parts = [
                Rect::from_edges(r.x, r.y, r.right(), hole.y),
                Rect::from_edges(r.x, hole.bottom(), r.right(), r.bottom()),
                Rect::from_edges(r.x, hole.y, hole.x, hole.bottom()),
                Rect::from_edges(hole.right(), hole.y, r.right(), hole.bottom()),
            ];
            rest.extend(parts.into_iter().filter(|p| !p.is_empty()));
        }
        self.rects = rest;
    }

    pub fn intersect(&mut self, clip: &Rect) {
        for r in &mut self.rects {
            *r = r.intersect(clip);
        }
        self.rects.retain(|r| !r.is_empty());
    }

    pub fn translate(&mut self, dx: i32, dy: i32) {
        for r in &mut self.rects {
            *r = r.translate(dx, dy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::tests::Rng;

    const N: i32 = 40;

    fn bitmap(region: &Region) -> Vec<u8> {
        let mut map = vec![0u8; (N * N) as usize];
        for r in region.rects() {
            for y in r.y..r.bottom() {
                for x in r.x..r.right() {
                    map[(y * N + x) as usize] += 1;
                }
            }
        }
        map
    }

    fn random_rect(rng: &mut Rng) -> Rect {
        let (x, y) = (rng.below(N as u32) as i32, rng.below(N as u32) as i32);
        Rect::new(
            x,
            y,
            rng.below((N - x) as u32 + 1) as i32,
            rng.below((N - y) as u32 + 1) as i32,
        )
    }

    #[test]
    fn set_operations_match_a_bitmap() {
        let mut rng = Rng(7);
        for _ in 0..300 {
            let mut region = Region::new();
            let mut model = vec![0u8; (N * N) as usize];
            for step in 0..12 {
                let r = random_rect(&mut rng);
                let add = step % 3 != 2;
                if add {
                    region.add(r)
                } else {
                    region.subtract(&r)
                }
                for y in r.y..r.bottom() {
                    for x in r.x..r.right() {
                        model[(y * N + x) as usize] = add as u8;
                    }
                }
                // Values above 1 would mean overlapping rectangles.
                assert_eq!(bitmap(&region), model);
            }
        }
    }

    #[test]
    fn damage_covers_everything_and_stays_short_and_disjoint() {
        let mut rng = Rng(11);
        for _ in 0..200 {
            let mut damage = Region::new();
            let mut exact = Region::new();
            for _ in 0..60 {
                let (x, y) = (rng.below(38) as i32, rng.below(38) as i32);
                let r = Rect::new(x, y, 1 + rng.below(2) as i32, 1 + rng.below(2) as i32);
                damage.add_damage(r);
                exact.add(r);
                assert!(damage.rects().len() <= Region::DAMAGE_LIMIT);
            }
            let (d, e) = (bitmap(&damage), bitmap(&exact));
            assert!(d.iter().zip(&e).all(|(d, e)| *d <= 1 && d >= e));
        }
    }

    #[test]
    fn neighbours_join() {
        let mut damage = Region::new();
        for x in 0..10 {
            damage.add_damage(Rect::new(x * 8, 0, 8, 16));
        }
        assert_eq!(damage.rects(), [Rect::new(0, 0, 80, 16)]);
    }
}
