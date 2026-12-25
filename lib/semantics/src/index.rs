//! Vectors of objects and the search over them.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::ops::Range;

use crate::model::Model;
use crate::pieces::pieces;

/// Pieces kept per object; what follows cannot be found by meaning.
pub const MAX_PIECES: usize = 128;
/// A direction in the space of the model. The bytes use their whole range
/// (the largest component is 127), `scale` brings the length back to one.
#[derive(Clone, Debug, PartialEq)]
pub struct Vector {
    pub(crate) values: Vec<i8>,
    pub(crate) scale: f32,
}

impl Vector {
    /// `None`: no direction (all zero or not finite).
    pub fn normalised(values: &[f32]) -> Option<Vector> {
        let largest = values.iter().fold(0f32, |m, v| m.max(v.abs()));
        if !(largest.is_finite() && largest > 0.0) {
            return None;
        }
        let values: Vec<i8> = values
            .iter()
            .map(|v| libm::roundf(v / largest * 127.0) as i8)
            .collect();
        let length = libm::sqrtf(dot(&values, &values) as f32);
        // A not-a-number among the values leaves nothing.
        (length > 0.0).then_some(Vector {
            values,
            scale: 1.0 / length,
        })
    }

    pub fn values(&self) -> impl Iterator<Item = f32> {
        self.values.iter().map(|v| f32::from(*v) * self.scale)
    }
}

fn dot(a: &[i8], b: &[i8]) -> i32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| i32::from(*a) * i32::from(*b))
        .sum()
}

/// Cosine similarity, 1 for the same direction.
pub fn similarity(a: &Vector, b: &Vector) -> f32 {
    dot(&a.values, &b.values) as f32 * a.scale * b.scale
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit<K> {
    pub key: K,
    /// Similarity of the closest piece.
    pub score: f32,
    /// Where that piece is in the text the object was added with.
    pub piece: Range<usize>,
}

struct Entry<K> {
    key: K,
    /// Range and scale of each piece; their vectors follow each other in
    /// `vectors`.
    pieces: Vec<(Range<u32>, f32)>,
}

/// Derived data: it can be built again from the texts at any time.
pub struct Index<K> {
    dimensions: usize,
    entries: Vec<Entry<K>>,
    vectors: Vec<i8>,
    keys: BTreeSet<K>,
}

impl<K: Copy + Ord> Index<K> {
    pub fn new(model: &Model<'_>) -> Self {
        Index {
            dimensions: model.dimensions(),
            entries: Vec::new(),
            vectors: Vec::new(),
            keys: BTreeSet::new(),
        }
    }

    /// Objects with at least one vector.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Adds an object or replaces what was known about it.
    pub fn insert(&mut self, model: &Model<'_>, key: K, text: &str) {
        self.remove(&key);
        if model.dimensions() != self.dimensions {
            return;
        }
        let mut kept = Vec::new();
        for range in pieces(text) {
            if kept.len() == MAX_PIECES {
                break;
            }
            if let Some(vector) = model.embed(&text[range.clone()]) {
                self.vectors.extend_from_slice(&vector.values);
                kept.push((range.start as u32..range.end as u32, vector.scale));
            }
        }
        if !kept.is_empty() {
            self.keys.insert(key);
            self.entries.push(Entry { key, pieces: kept });
        }
    }

    pub fn remove(&mut self, key: &K) {
        if !self.keys.remove(key) {
            return;
        }
        let mut at = 0;
        let mut position = 0;
        while position < self.entries.len() {
            let length = self.entries[position].pieces.len() * self.dimensions;
            if self.entries[position].key == *key {
                self.vectors.drain(at..at + length);
                self.entries.remove(position);
                return;
            }
            at += length;
            position += 1;
        }
    }

    /// The closest objects with a similarity of at least `threshold`, best
    /// first, at most `limit`.
    pub fn search(&self, query: &Vector, threshold: f32, limit: usize) -> Vec<Hit<K>> {
        if query.values.len() != self.dimensions {
            return Vec::new();
        }
        let mut vectors = self.vectors.chunks_exact(self.dimensions);
        let mut hits = Vec::new();
        for entry in &self.entries {
            let mut best: Option<(f32, &Range<u32>)> = None;
            for ((range, scale), vector) in entry.pieces.iter().zip(vectors.by_ref()) {
                let score = dot(&query.values, vector) as f32 * scale;
                if best.is_none_or(|(other, _)| score > other) {
                    best = Some((score, range));
                }
            }
            if let Some((score, range)) = best {
                let score = score * query.scale;
                if score >= threshold {
                    hits.push(Hit {
                        key: entry.key,
                        score,
                        piece: range.start as usize..range.end as usize,
                    });
                }
            }
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.key.cmp(&b.key)));
        hits.truncate(limit);
        hits
    }
}
