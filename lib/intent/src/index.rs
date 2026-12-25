//! What there is: names, kinds, times and collections of all objects, in
//! memory, so that every key press can be answered at once.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_contracts::common::{ObjectId, Value};
use synordel_contracts::storage::ObjectInfo;

use crate::words::{Matcher, key, letters, tolerance};

pub const COLLECTION: &str = "system/collection";
pub const CONTEXT: &str = "system/context";
/// Property with the tags of an object, a list of texts.
pub const TAGS: &str = "tags";
/// Matches of one name that are looked at further.
const MAX_MATCHES: usize = 24;
/// Names whose similar ones are remembered until something changes.
const MAX_REMEMBERED: usize = 64;

/// Worse matches are suggestions, but nothing a goal can mean.
pub const CERTAIN: u32 = 65;

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: ObjectId,
    pub kind: String,
    pub name: String,
    pub created: i64,
    pub modified: i64,
    /// Bytes of the content.
    pub size: u64,
    pub recovery: bool,
    pub tags: Vec<String>,
    /// `name` as it is compared.
    key: String,
    letters: u32,
}

impl Entry {
    pub fn is_collection(&self) -> bool {
        self.kind == COLLECTION
    }

    /// Objects the system keeps for itself: configuration, audit log.
    pub fn is_internal(&self) -> bool {
        self.kind.starts_with("system/") && !self.is_collection()
    }

    /// Whether a goal can mean it where objects of these kinds are wanted: what
    /// the system keeps for itself only if its kind is asked for by name.
    pub fn is_meant(&self, kinds: &[String]) -> bool {
        !self.is_internal() || kinds.contains(&self.kind)
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

/// An object whose name fits, with 0..=100 for how well.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub entry: usize,
    pub score: u32,
}

#[derive(Default)]
pub struct Index {
    entries: Vec<Entry>,
    places: BTreeMap<ObjectId, usize>,
    names: BTreeMap<String, Vec<ObjectId>>,
    members: BTreeMap<ObjectId, BTreeSet<ObjectId>>,
    /// Similar names, by name: reading a goal asks for the same ones often.
    similar: RefCell<BTreeMap<String, Rc<Vec<Match>>>>,
}

impl Index {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, id: ObjectId) -> Option<&Entry> {
        self.places.get(&id).map(|&place| &self.entries[place])
    }

    /// Adds an object or takes over its new state.
    pub fn insert(&mut self, info: &ObjectInfo) {
        self.similar.get_mut().clear();
        self.remove_name(info.id);
        let key = key(&info.name);
        let entry = Entry {
            id: info.id,
            kind: info.kind.clone(),
            name: info.name.clone(),
            created: info.created,
            modified: info.modified,
            size: info.size,
            recovery: info.recovery,
            tags: tags(info),
            letters: letters(&key),
            key: key.clone(),
        };
        self.names.entry(key).or_default().push(info.id);
        match self.places.get(&info.id) {
            Some(&place) => self.entries[place] = entry,
            None => {
                self.places.insert(info.id, self.entries.len());
                self.entries.push(entry);
            }
        }
    }

    fn remove_name(&mut self, id: ObjectId) {
        let Some(&place) = self.places.get(&id) else {
            return;
        };
        let name = &self.entries[place].key;
        if let Some(same) = self.names.get_mut(name) {
            same.retain(|other| *other != id);
            if same.is_empty() {
                self.names.remove(name);
            }
        }
    }

    pub fn remove(&mut self, id: ObjectId) {
        self.similar.get_mut().clear();
        self.remove_name(id);
        self.members.remove(&id);
        if let Some(place) = self.places.remove(&id) {
            self.entries.swap_remove(place);
            if let Some(moved) = self.entries.get(place) {
                self.places.insert(moved.id, place);
            }
        }
    }

    pub fn set_members(&mut self, collection: ObjectId, members: BTreeSet<ObjectId>) {
        self.members.insert(collection, members);
    }

    pub fn contains(&self, collection: ObjectId, object: ObjectId) -> bool {
        self.members
            .get(&collection)
            .is_some_and(|members| members.contains(&object))
    }

    pub fn in_any_collection(&self, object: ObjectId) -> bool {
        self.members
            .values()
            .any(|members| members.contains(&object))
    }

    /// Objects whose name is, contains or resembles `name`, best first. Only
    /// matches of the best quality are complete.
    pub fn find(&self, name: &str, wanted: impl Fn(&Entry) -> bool) -> Vec<Match> {
        let query = key(name);
        if query.is_empty() {
            return Vec::new();
        }
        let mut out = self.same(&query, &wanted);
        if out.is_empty() {
            let similar = self.similar(&query);
            out.extend(
                similar
                    .iter()
                    .filter(|found| wanted(&self.entries[found.entry])),
            );
        }
        self.sort(&mut out);
        out
    }

    /// Objects with exactly this name, the one changed last first.
    pub fn exact(&self, name: &str, wanted: impl Fn(&Entry) -> bool) -> Vec<Match> {
        let mut out = self.same(&key(name), &wanted);
        self.sort(&mut out);
        out
    }

    /// Whether a goal can mean another object with the same name.
    pub fn has_twin(&self, entry: &Entry) -> bool {
        let same = self.same(&entry.key, &|other| {
            other.id != entry.id && !other.is_internal()
        });
        !same.is_empty()
    }

    /// Other objects with the same name that a goal can mean.
    pub fn twins<'a>(&'a self, entry: &'a Entry) -> impl Iterator<Item = &'a Entry> {
        let same = self.same(&entry.key, &|other| {
            other.id != entry.id && !other.is_internal()
        });
        same.into_iter().map(|found| &self.entries[found.entry])
    }

    /// Collections with the object.
    pub fn collections_of(&self, object: ObjectId) -> impl Iterator<Item = &Entry> {
        let all = self.members.iter();
        all.filter(move |(_, members)| members.contains(&object))
            .filter_map(|(collection, _)| self.get(*collection))
    }

    fn same(&self, key: &str, wanted: &impl Fn(&Entry) -> bool) -> Vec<Match> {
        let same = self.names.get(key).into_iter().flatten();
        same.filter_map(|id| self.places.get(id).copied())
            .filter(|&entry| wanted(&self.entries[entry]))
            .map(|entry| Match { entry, score: 100 })
            .collect()
    }

    fn sort(&self, out: &mut Vec<Match>) {
        out.sort_by(|a, b| {
            let (x, y) = (&self.entries[a.entry], &self.entries[b.entry]);
            (b.score.cmp(&a.score))
                .then(y.modified.cmp(&x.modified))
                .then(x.id.cmp(&y.id))
        });
        out.truncate(MAX_MATCHES);
    }

    fn similar(&self, query: &str) -> Rc<Vec<Match>> {
        if let Some(known) = self.similar.borrow().get(query) {
            return known.clone();
        }
        let question = Question::new(query);
        let mut out = Vec::new();
        for (entry, own) in self.entries.iter().enumerate() {
            let score = question.score(own);
            if score > 0 {
                out.push(Match { entry, score });
            }
        }
        let out = Rc::new(out);
        let mut similar = self.similar.borrow_mut();
        if similar.len() >= MAX_REMEMBERED {
            similar.clear();
        }
        similar.insert(query.into(), out.clone());
        out
    }
}

/// A name that is compared with all others.
struct Question<'a> {
    text: &'a str,
    /// Without spaces.
    joined: String,
    limit: usize,
    whole: Matcher,
    words: Vec<(&'a str, Matcher, usize)>,
}

impl<'a> Question<'a> {
    fn new(text: &'a str) -> Question<'a> {
        Question {
            text,
            joined: text.replace(' ', ""),
            limit: tolerance(text.len()),
            whole: Matcher::new(text),
            words: text
                .split(' ')
                .map(|word| (word, Matcher::new(word), tolerance(word.len())))
                .collect(),
        }
    }

    /// How well a name fits that is not the same.
    fn score(&self, entry: &Entry) -> u32 {
        let query = self.text;
        // A letter the name does not have is a typing error.
        if (self.whole.letters & !entry.letters).count_ones() as usize > self.limit {
            return 0;
        }
        let name = entry.key.as_str();
        // `Reise Plan` and `Reiseplan`; `Einkaufs` and `Einkauf`.
        let joined = &self.joined;
        let length = joined.len()..=joined.len() + 4;
        if length.contains(&name.len()) && name.replace(' ', "") == *joined {
            return 97;
        }
        // `in den ersten Schritten` for `Erste Schritte`; what is shorter than
        // the name may be a word of a better one.
        if query.len() >= name.len()
            && name.split(' ').count() == self.words.len()
            && name
                .split(' ')
                .zip(&self.words)
                .all(|(own, word)| inflected(own, word.0))
        {
            return 95;
        }
        if name.len().abs_diff(query.len()) <= 2 {
            let genitive = |a: &str, b: &str| {
                a.strip_suffix('s') == Some(b) || a.strip_suffix("es") == Some(b)
            };
            if genitive(query, name) || genitive(name, query) {
                return 95;
            }
        }
        if query.len() < 3 {
            // Enough to suggest something while typing, see `CERTAIN`.
            return if name.starts_with(query) { 60 } else { 0 };
        }
        let mut score = 0;
        if self.whole.letters & !entry.letters == 0 {
            let own = |word: &str, whole: bool| {
                name.split(' ')
                    .any(|own| own.starts_with(word) && (!whole || own.len() == word.len()))
            };
            if self.words.iter().all(|(word, ..)| own(word, false)) {
                // The more of the name is given, the better.
                let share = (query.len() * 10 / name.len().max(1)).min(10) as u32;
                score = if name.starts_with(query) { 80 } else { 76 } + share;
                // Whole words of it: `das Protokoll` for `Meeting Protokoll`.
                if query.len() >= 4 && self.words.iter().all(|(word, ..)| own(word, true)) {
                    score = score.max(89);
                }
            } else if query.len() >= 4 && name.contains(query) {
                score = 72;
            }
        }
        // Typing errors, in the whole name or in single words of it.
        if let Some(errors) = self.whole.typos(name, self.limit) {
            return score.max(92 - 4 * errors as u32);
        }
        if score == 0 && query.len() >= 5 {
            let mut total = 0;
            let resembles = self.words.iter().all(|(_, matcher, limit)| {
                let own = name.split(' ').filter_map(|own| matcher.typos(own, *limit));
                let best = own.min();
                total += best.unwrap_or(0) as u32;
                best.is_some()
            });
            if resembles {
                return 74u32.saturating_sub(4 * total);
            }
            // The beginning of a name, while it is typed.
            let start = name.get(..query.len());
            if start.is_some_and(|start| self.whole.typos(start, 1).is_some()) {
                return 68;
            }
        }
        score
    }
}

/// Whether two words are the same but for their ending.
pub(crate) fn inflected(a: &str, b: &str) -> bool {
    const ENDINGS: [&str; 8] = ["", "e", "en", "er", "em", "es", "n", "s"];
    let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    let ending = |word: &str| word.get(same..).is_some_and(|end| ENDINGS.contains(&end));
    a == b || (same >= 4 && ending(a) && ending(b))
}

fn tags(info: &ObjectInfo) -> Vec<String> {
    let property = info.properties.iter().find(|p| p.name == TAGS);
    match property.map(|property| &property.value) {
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::Text(text) => Some(key(text)),
                _ => None,
            })
            .collect(),
        Some(Value::Text(text)) => alloc::vec![key(&text.to_string())],
        _ => Vec::new(),
    }
}
