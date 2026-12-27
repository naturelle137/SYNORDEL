//! From words to objects: `die letzte Notiz`, `alle Notizen von heute`,
//! `Einkauf`, `diese`, `alles über Tragflächen`.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::kind_matches;
use synordel_contracts::common::ObjectId;

use crate::index::{CERTAIN, COLLECTION, Entry, Index, inflected};
use crate::moments::{Clock, Range, number, parse};
use crate::sets::{self, Without};
use crate::words::{Kind, Token, key};

/// Objects one reference may stand for.
pub const MAX_OBJECTS: usize = 500;
/// Meanings of one reference that are shown to choose from.
const MAX_MEANINGS: usize = 4;
/// Name of a collection that may differ from what was said, if nothing is
/// changed, and if something is: joined or inflected, but no typing error.
const SIMILAR: u32 = 84;
pub(crate) const SAME: u32 = 95;

/// What an earlier part of the goal was about: `erstelle … und lege sie …`.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Objects(Vec<ObjectId>),
    /// Result of a step, counted from 1, and its kind if known.
    Step(u8, Option<String>),
}

/// Where a reference is resolved.
pub struct Scope<'a> {
    pub index: &'a Index,
    pub clock: Clock,
    /// The object the user is looking at.
    pub focus: Option<ObjectId>,
    /// The latest thing the goal has mentioned.
    pub last: Option<&'a Target>,
    /// Objects whose content has these words, `None` if nobody has looked yet.
    pub search: &'a dyn Fn(&str) -> Option<Vec<ObjectId>>,
    /// What is found will be changed. A description then takes only what it
    /// surely means: a sentence about many objects does not name them all.
    pub changes: bool,
    /// Only what is in this collection is described: `A und B aus Y`.
    pub inside: Option<ObjectId>,
    /// The object chosen as the answer to a question.
    pub bound: Option<ObjectId>,
}

/// What the parameter accepts.
#[derive(Clone, Copy)]
pub struct Want<'a> {
    pub kinds: &'a [String],
    /// Looks in Recovery (`Some(true)`), outside of it, or everywhere.
    pub recovery: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub target: Target,
    /// 0..=100.
    pub score: u32,
    /// A description of several objects, not a list of names.
    pub set: bool,
    /// Found by content, which says little about what it is about.
    pub guess: bool,
    /// The description the objects were found by.
    pub filter: Option<Box<Filter>>,
    /// The descriptions in a list of several.
    pub parts: Vec<Filter>,
}

impl Found {
    fn new(objects: Vec<ObjectId>, score: u32) -> Found {
        Found {
            target: Target::Objects(objects),
            score,
            set: false,
            guess: false,
            filter: None,
            parts: Vec::new(),
        }
    }
}

/// Why nothing was found.
#[derive(Clone, Debug, PartialEq)]
pub enum Missing {
    /// Nothing has this name. The text is as the user wrote it; `explicit`
    /// says that a word such as `Sammlung` named the kind.
    Name {
        text: String,
        explicit: bool,
    },
    /// A description names a collection that is not there.
    Collection(String),
    /// In a list of names several objects have this one.
    Several(String),
    /// The description fits nothing.
    Nothing,
    /// `diese` without an object in view.
    NoFocus,
    TooMany,
    /// The words do not refer to an object.
    NotOne,
    /// A condition of which this part is not understood.
    Condition(String),
}

/// Word for a kind of object.
struct KindWord {
    one: &'static [&'static str],
    many: &'static [&'static str],
    pattern: &'static str,
}

const KINDS: &[KindWord] = &[
    KindWord {
        one: &["notiz", "note", "zettel", "memo"],
        many: &["notizen", "notes", "memos"],
        pattern: "text/note",
    },
    KindWord {
        one: &["sammlung", "collection", "ordner", "folder"],
        many: &["sammlungen", "collections", "folders"],
        pattern: COLLECTION,
    },
    KindWord {
        one: &["bild", "foto", "image", "picture", "photo", "grafik"],
        many: &[
            "bilder", "bildern", "fotos", "images", "pictures", "photos", "grafiken",
        ],
        pattern: "image/*",
    },
    KindWord {
        one: &["text", "dokument", "document"],
        many: &[
            "texte",
            "texten",
            "texts",
            "dokumente",
            "dokumenten",
            "documents",
        ],
        pattern: "text/*",
    },
    KindWord {
        one: &["video", "film"],
        many: &["videos", "filme", "filmen"],
        pattern: "video/*",
    },
    KindWord {
        one: &["song", "lied", "aufnahme", "recording"],
        many: &[
            "songs",
            "lieder",
            "liedern",
            "musik",
            "music",
            "aufnahmen",
            "recordings",
        ],
        pattern: "audio/*",
    },
    KindWord {
        one: &[
            "objekt", "object", "datei", "file", "element", "item", "ding", "eintrag",
        ],
        many: &[
            "objekte",
            "objekten",
            "objects",
            "dateien",
            "files",
            "elemente",
            "elementen",
            "items",
            "dinge",
            "things",
            "sachen",
            "eintraege",
        ],
        pattern: "*",
    },
];

/// Pattern of a kind word and whether it means several.
pub fn kind_word(token: &Token) -> Option<(&'static str, bool)> {
    if token.kind != Kind::Word {
        return None;
    }
    let word = token.norm.as_str();
    KINDS.iter().find_map(|kind| {
        if kind.one.contains(&word) {
            Some((kind.pattern, false))
        } else if kind.many.contains(&word) {
            Some((kind.pattern, true))
        } else {
            None
        }
    })
}

/// `Einkaufsnotiz` → `Einkauf` and the kind of `notiz`.
fn compound(word: &str) -> Option<(&str, &'static str)> {
    KINDS.iter().take(3).find_map(|kind| {
        let name = kind.one.iter().find_map(|one| word.strip_suffix(one))?;
        let name = name.trim_end_matches('-');
        (name.len() >= 3).then_some((name, kind.pattern))
    })
}

pub(crate) const ARTICLES: &[&str] = &[
    "der", "die", "das", "den", "dem", "des", "the", "mein", "meine", "meinen", "meinem", "meiner",
    "meines", "my", "unsere", "unser", "unseren", "our", "ein", "eine", "einen", "einem", "einer",
    "namens", "called", "named", "von", "of", "me", "mir", "uns", "us",
];
const PRONOUNS: &[&str] = &[
    "es", "sie", "ihn", "ihm", "ihr", "ihnen", "das", "dies", "dieses", "diese", "diesen",
    "diesem", "dieser", "it", "this", "that", "them", "these", "those", "hier", "beide", "beides",
    "both", "dasselbe",
];
const THIS: &[&str] = &[
    "diese",
    "dieses",
    "diesen",
    "diesem",
    "dieser",
    "this",
    "that",
    "these",
    "those",
    "aktuelle",
    "aktuellen",
    "aktuelles",
    "current",
    "geoeffnete",
    "geoeffneten",
    "offene",
    "offenen",
    "open",
    "selected",
    "ausgewaehlte",
    "ausgewaehlten",
];
/// Something the goal itself makes, never what is in view. New objects are
/// called `Neue Notiz`, too.
const NEW: &[&str] = &["neue", "neuen", "neues", "new"];
const ALL: &[&str] = &[
    "alle",
    "allen",
    "aller",
    "alles",
    "saemtliche",
    "saemtlichen",
    "jede",
    "jedes",
    "jeden",
    "all",
    "every",
    "everything",
    "each",
    "any",
];
const EVERYTHING: &[&str] = &["alles", "everything"];
const NEWEST: &[&str] = &[
    "letzte",
    "letzten",
    "letzter",
    "letztes",
    "letztem",
    "neueste",
    "neuesten",
    "neuester",
    "neuestes",
    "neuste",
    "neusten",
    "juengste",
    "juengsten",
    "juengstes",
    "aktuellste",
    "aktuellsten",
    "last",
    "latest",
    "newest",
    "recent",
];
const OLDEST: &[&str] = &[
    "aelteste",
    "aeltesten",
    "aeltestes",
    "aeltester",
    "oldest",
    "erste",
    "ersten",
    "erstes",
    "erster",
    "first",
];
const CREATED: &[&str] = &[
    "erstellt",
    "erstellte",
    "erstellten",
    "erstelltes",
    "angelegt",
    "angelegte",
    "angelegten",
    "created",
    "made",
    "geschrieben",
    "geschriebene",
    "geschriebenen",
    "written",
];
pub(crate) const CHANGED: &[&str] = &[
    "geaendert",
    "geaenderte",
    "geaenderten",
    "geaendertes",
    "bearbeitet",
    "bearbeitete",
    "bearbeiteten",
    "bearbeitetes",
    "changed",
    "edited",
    "modified",
    "updated",
];
const DELETED: &[&str] = &[
    "geloescht",
    "geloeschte",
    "geloeschten",
    "geloeschtes",
    "deleted",
    "discarded",
    "removed",
    "verworfene",
    "verworfenen",
];
const NEGATIONS: &[&str] = &[
    "nicht", "nie", "niemals", "kein", "keine", "keinen", "keines", "not", "don't", "never",
    "dont", "no", "ausser", "except",
];
pub(crate) const COLLECTION_WORDS: &[&str] = &[
    "sammlung",
    "sammlungen",
    "collection",
    "collections",
    "ordner",
    "folder",
    "folders",
];
const LARGEST: &[&str] = &[
    "groesste",
    "groessten",
    "groesstes",
    "groesster",
    "largest",
    "biggest",
];
const SMALLEST: &[&str] = &[
    "kleinste",
    "kleinsten",
    "kleinstes",
    "kleinster",
    "smallest",
];
const RECOVERY: &[&str] = &[
    "wiederherstellung",
    "papierkorb",
    "recovery",
    "trash",
    "bin",
];
/// Verbs at the end of a relative clause: `die Tragflächen enthalten`.
const CLAUSE_VERBS: &[&str] = &[
    "enthalten",
    "enthaelt",
    "heissen",
    "heisst",
    "erwaehnen",
    "erwaehnt",
    "behandeln",
    "handeln",
    "sind",
    "ist",
    "liegen",
    "liegt",
    "stehen",
    "steht",
    "wurden",
    "wurde",
    "habe",
    "haben",
    "are",
    "is",
    "were",
    "was",
];

fn any(token: Option<&Token>, words: &[&str]) -> bool {
    token.is_some_and(|token| token.is_any(words))
}

/// Which of the objects a number takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Newest,
    Oldest,
    Largest,
    Smallest,
}

impl Order {
    pub fn by_size(self) -> bool {
        matches!(self, Order::Largest | Order::Smallest)
    }
}

/// Description of a set, as `alle Notizen von heute aus Arbeit`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// Pattern of the kind.
    pub kind: Option<&'static str>,
    pub range: Option<Range>,
    /// `erstellt` or `geändert`; `None` = both.
    pub created: Option<bool>,
    pub collection: Option<ObjectId>,
    /// Others that have the same name.
    pub twins: Vec<ObjectId>,
    /// Further collections of `aus A und B`.
    pub also: Vec<ObjectId>,
    /// How well the name of the collection fits, 0 without one.
    pub fit: u32,
    pub loose: bool,
    pub recovery: Option<bool>,
    /// Words in name or content.
    pub text: Option<String>,
    pub name: Option<String>,
    pub tag: Option<String>,
    /// How many, and which of them.
    pub count: Option<(usize, Order)>,
    /// Changed, and so created, before this.
    pub older: Option<i64>,
    /// Created at this time or later.
    pub newer: Option<i64>,
    /// Without any tag.
    pub untagged: bool,
    pub without_tags: Vec<String>,
    /// `außer`, `nicht`: what is taken away.
    pub without: Vec<Without>,
    /// A list of exceptions, `außer …`: what follows `und` could be one more.
    pub listed: bool,
    /// `alle`, or a plural.
    pub all: bool,
    /// `die Notiz von gestern`: one of them is meant.
    pub one: bool,
    /// `alle` or `all` without a noun: an exception may bring it.
    pub bare: bool,
}

impl Filter {
    /// Whether an object search cannot say it.
    pub fn is_more_than_a_search(&self) -> bool {
        self.older.is_some()
            || self.newer.is_some()
            || self.untagged
            || !self.without_tags.is_empty()
            || !self.without.is_empty()
            || self.loose
            // One object is opened, not searched for.
            || self.count.is_some_and(|(count, order)| count > 1 && order != Order::Newest)
    }

    /// The same set, before anything is taken out of it or counted.
    pub(crate) fn of_those(&self) -> Filter {
        Filter {
            count: None,
            without: Vec::new(),
            listed: false,
            all: true,
            one: false,
            bare: false,
            ..self.clone()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        Filter {
            kind: None,
            all: false,
            one: false,
            bare: false,
            ..self.clone()
        } == Filter::default()
    }

    fn fits(&self, entry: &Entry, scope: &Scope<'_>, want: &Want<'_>) -> bool {
        let recovery = self.recovery.or(want.recovery);
        if !entry.is_meant(want.kinds)
            || recovery.is_some_and(|recovery| entry.recovery != recovery)
        {
            return false;
        }
        if !accepts(want.kinds, &entry.kind) {
            return false;
        }
        match self.kind {
            Some(pattern) if !kind_matches(pattern, &entry.kind) => return false,
            // `die letzte Änderung` is about content, not about collections.
            None if entry.is_collection() && self.kind != Some(COLLECTION) => {
                let asked = want.kinds.iter().any(|kind| kind == COLLECTION);
                if !asked && self.count.is_some() {
                    return false;
                }
            }
            _ => {}
        }
        if let Some(range) = &self.range {
            let fits = match self.created {
                Some(true) => range.contains(entry.created),
                Some(false) => range.contains(entry.modified),
                None => range.contains(entry.created) || range.contains(entry.modified),
            };
            if !fits {
                return false;
            }
        }
        if self.collection.is_some()
            && !self
                .places()
                .any(|place| scope.index.contains(place, entry.id))
        {
            return false;
        }
        if self.loose && (entry.is_collection() || scope.index.in_any_collection(entry.id)) {
            return false;
        }
        if let Some(name) = &self.name {
            let fits = match scope.changes {
                true => has_words(entry.key(), name),
                false => entry.key().contains(name.as_str()),
            };
            if !fits {
                return false;
            }
        }
        if let Some(tag) = &self.tag
            && !entry.tags.contains(tag)
        {
            return false;
        }
        // What is changed later is not old, whenever it was made.
        !(self.older.is_some_and(|time| entry.modified >= time)
            || self.newer.is_some_and(|time| entry.created < time)
            || self.untagged && !entry.tags.is_empty()
            || self.without_tags.iter().any(|tag| entry.tags.contains(tag)))
    }

    /// Whether content was looked into.
    fn searches(&self) -> bool {
        self.text.is_some()
            || self.without.iter().any(|without| match without {
                Without::Filter(filter) => filter.searches(),
                Without::Objects(_) => false,
            })
    }

    /// The collections the objects have to be in one of.
    pub fn places(&self) -> impl Iterator<Item = ObjectId> + '_ {
        let all = self.collection.iter().chain(&self.twins).chain(&self.also);
        all.copied()
    }

    /// All objects that fit, the newest first. `Err` if somebody has to look
    /// into the contents first.
    pub fn objects(&self, scope: &Scope<'_>, want: &Want<'_>) -> Result<Vec<ObjectId>, String> {
        let mut fitting: Vec<&Entry> = scope
            .index
            .entries()
            .iter()
            .filter(|entry| self.fits(entry, scope, want))
            .collect();
        if let Some(place) = scope.inside {
            fitting.retain(|entry| scope.index.contains(place, entry.id));
        }
        if let Some(text) = &self.text {
            let found = (scope.search)(text).ok_or_else(|| text.clone())?;
            let text = key(text);
            let words: Vec<&str> = text.split(' ').collect();
            // `Rom` is not in `Stromrechnung`, but in `Romreise`.
            let has = |name: &str, word: &str| match scope.changes {
                true => name
                    .split(' ')
                    .any(|own| own.starts_with(word) || inflected(own, word)),
                false => name.contains(word),
            };
            fitting.retain(|entry| {
                found.contains(&entry.id)
                    // Without a letter it says nothing, not everything.
                    || !text.is_empty() && words.iter().all(|word| has(entry.key(), word))
            });
        }
        if !self.without.is_empty() {
            // Generously: what may be meant to stay, stays.
            let generous = Scope {
                changes: false,
                ..*scope
            };
            let mut gone = BTreeSet::new();
            for without in &self.without {
                match without {
                    Without::Objects(all) => gone.extend(all.iter().copied()),
                    Without::Filter(filter) => gone.extend(filter.objects(&generous, want)?),
                }
            }
            fitting.retain(|entry| !gone.contains(&entry.id));
        }
        let time = |entry: &Entry| match self.created {
            Some(true) => entry.created,
            _ => entry.modified,
        };
        fitting.sort_by(|a, b| time(b).cmp(&time(a)).then(a.id.cmp(&b.id)));
        if let Some((count, order)) = self.count {
            match order {
                Order::Newest => {}
                Order::Oldest => fitting.reverse(),
                Order::Largest | Order::Smallest => {
                    // A collection has no size of its own.
                    fitting.retain(|entry| !entry.is_collection());
                    fitting.sort_by_key(|entry| entry.size);
                    if order == Order::Largest {
                        fitting.sort_by_key(|entry| core::cmp::Reverse(entry.size));
                    }
                }
            }
            fitting.truncate(count);
        }
        Ok(fitting.into_iter().map(|entry| entry.id).collect())
    }
}

/// Whether the words stand in the name, one after the other, but for their
/// endings.
fn has_words(name: &str, words: &str) -> bool {
    let name: Vec<&str> = name.split(' ').collect();
    let words: Vec<&str> = words.split(' ').collect();
    let mut places = name.windows(words.len());
    places.any(|own| {
        own.iter()
            .zip(&words)
            .all(|(own, word)| inflected(own, word))
    })
}

fn accepts(kinds: &[String], kind: &str) -> bool {
    kinds.is_empty() || kinds.iter().any(|pattern| kind_matches(pattern, kind))
}

/// Text of tokens as the user wrote it, without quotation marks around it.
pub fn raw(text: &str, tokens: &[Token]) -> String {
    // Words that were put in another order stand for themselves.
    if tokens.windows(2).any(|pair| pair[1].start < pair[0].end) {
        let words: Vec<&str> = tokens
            .iter()
            .map(|token| &text[token.start..token.end])
            .collect();
        return words.join(" ");
    }
    match tokens {
        [] => String::new(),
        [one] => text[one.start..one.end].trim().into(),
        [first, .., last] => {
            // Marks belong to the text if it is more than the quoted part.
            let start = match first.kind {
                Kind::Quoted => text[..first.start]
                    .char_indices()
                    .next_back()
                    .map_or(0, |c| c.0),
                _ => first.start,
            };
            let end = match last.kind {
                Kind::Quoted => {
                    last.end + text[last.end..].chars().next().map_or(0, char::len_utf8)
                }
                _ => last.end,
            };
            text[start..end].trim().into()
        }
    }
}

fn trim(mut tokens: &[Token]) -> &[Token] {
    while let [
        Token {
            kind: Kind::Mark, ..
        },
        rest @ ..,
    ] = tokens
    {
        tokens = rest;
    }
    while let [
        rest @ ..,
        Token {
            kind: Kind::Mark, ..
        },
    ] = tokens
    {
        tokens = rest;
    }
    tokens
}

/// Resolves the words of an object parameter. Several results = ambiguous,
/// best first. The error text of `Err(Ok(text))` names content to search for.
pub fn resolve(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Result<Vec<Found>, Trouble> {
    let tokens = trim(tokens);
    if sets::first_marker(tokens).is_some() {
        return conditional(text, tokens, want, scope);
    }
    if tokens.is_empty() || tokens.iter().any(|token| token.is_any(NEGATIONS)) {
        return Err(Missing::NotOne.into());
    }
    let found = pronoun(text, tokens, want, scope)?;
    if !found.is_empty() {
        return Ok(found);
    }
    // `Einkauf und Urlaub` may be one name.
    let whole = single(text, tokens, want, scope);
    let clear =
        matches!(&whole, Ok(found) if found.first().is_some_and(|f| f.score >= 90 || f.set));
    if clear || matches!(whole, Err(Trouble::Search(_))) {
        return whole;
    }
    list(text, tokens, want, scope).unwrap_or(whole)
}

/// Words with a condition: the name of an object, or a description that is
/// understood to its last word, or several of these with `und`. Nothing
/// similar.
fn conditional(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Result<Vec<Found>, Trouble> {
    let whole = condition_part(text, tokens, want, scope);
    let none = matches!(
        whole,
        Err(Trouble::Missing(
            Missing::Condition(_) | Missing::Collection(_)
        ))
    );
    match none {
        true => joined(text, tokens, want, scope).unwrap_or(whole),
        false => whole,
    }
}

/// One name or one description of words with a condition.
fn condition_part(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Result<Vec<Found>, Trouble> {
    let mut name = tokens;
    while let [first, rest @ ..] = name
        && !rest.is_empty()
        && (first.is_any(ARTICLES) || kind_word(first).is_some_and(|k| !k.1))
    {
        name = rest;
    }
    for name in [tokens, name] {
        // `Ohne Titel` can be what something is called.
        let exact = scope
            .index
            .exact(&raw(text, name), |entry| usable(entry, None, want));
        if !exact.is_empty() {
            return Ok(ambiguous(&exact, scope));
        }
    }
    match describe(text, tokens, scope) {
        Ok(filter) if filter.all || !filter.is_empty() => described(filter, want, scope),
        Err(Some(missing)) => Err(Missing::Collection(missing).into()),
        _ => Err(Missing::Condition(not_understood(text, tokens, scope)).into()),
    }
}

/// Places where one part of a list can end and the next one begin.
const BETWEEN: &[&str] = &["und", "and", ",", "sowie", "&"];

/// `die drei größten Objekte und die Notizen ohne Schlagwort`: parts that are
/// each understood to their last word, the longest first. A part that fits
/// nothing adds nothing. `None` if the words are not such a list; after a list
/// of exceptions nothing is a part of its own, as it could be one more of them.
fn joined(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Option<Result<Vec<Found>, Trouble>> {
    let parts = match split(text, tokens, want, scope, 0, &mut BTreeSet::new())? {
        Ok(parts) => parts,
        Err(trouble) => return Some(Err(trouble)),
    };
    let count = parts.len();
    let found: Vec<Part<'_>> = parts.into_iter().filter(|p| !p.1.is_empty()).collect();
    if count < 2 {
        return None;
    }
    if found.is_empty() {
        return Some(Err(Missing::Nothing.into()));
    }
    let described: Vec<Filter> = found
        .iter()
        .flat_map(|(_, own)| {
            own.iter()
                .filter_map(|found| found.filter.as_deref().cloned())
        })
        .collect();
    let together = together(text, found, scope)?;
    Some(together.map(|mut meanings| {
        for meaning in &mut meanings {
            meaning.set = true;
            meaning.parts = described.clone();
        }
        meanings
    }))
}

/// The parts from token `from` on. `failed` holds where no split was found.
fn split<'t>(
    text: &str,
    tokens: &'t [Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
    from: usize,
    failed: &mut BTreeSet<usize>,
) -> Option<Result<Vec<Part<'t>>, Trouble>> {
    if failed.contains(&from) || failed.len() > MAX_PARTS {
        return None;
    }
    let ends = |end: usize| end == tokens.len() || tokens[end].is_any(BETWEEN);
    for end in (from + 1..=tokens.len()).rev().filter(|&end| ends(end)) {
        let part = trim(&tokens[from..end]);
        if part.is_empty() {
            continue;
        }
        let found = match sets::first_marker(part) {
            Some(_) => condition_part(text, part, want, scope),
            None => single(text, part, want, scope),
        };
        let found = match found {
            Ok(found) => found,
            // A topic or a name that fits nothing may be words that were
            // not understood.
            Err(Trouble::Missing(Missing::Nothing))
                if describe(text, part, scope)
                    .is_ok_and(|filter| filter.text.is_none() && filter.name.is_none()) =>
            {
                Vec::new()
            }
            Err(search @ Trouble::Search(_)) => return Some(Err(search)),
            Err(_) => continue,
        };
        let listed = found
            .iter()
            .any(|found| found.filter.as_ref().is_some_and(|filter| filter.listed));
        let mut next = end;
        while next < tokens.len() && tokens[next].is_any(BETWEEN) {
            next += 1;
        }
        if next >= tokens.len() {
            return Some(Ok(alloc::vec![(part, found)]));
        }
        if listed {
            continue;
        }
        match split(text, tokens, want, scope, next, failed) {
            Some(Ok(mut rest)) => {
                rest.insert(0, (part, found));
                return Some(Ok(rest));
            }
            Some(trouble) => return Some(trouble),
            None => {}
        }
    }
    failed.insert(from);
    None
}

/// The parts of a list of descriptions and names, as their words.
pub fn parts<'t>(
    text: &str,
    tokens: &'t [Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Option<Vec<&'t [Token]>> {
    let parts = split(text, trim(tokens), want, scope, 0, &mut BTreeSet::new())?.ok()?;
    let any_described = parts
        .iter()
        .any(|(part, _)| is_choice(text, part, scope) || sets::first_marker(part).is_some());
    (parts.len() > 1 && any_described).then(|| parts.into_iter().map(|part| part.0).collect())
}

/// The part of a description that stands behind what is understood of it.
pub fn not_understood(text: &str, tokens: &[Token], scope: &Scope<'_>) -> String {
    let marker = sets::first_marker(tokens).unwrap_or(0);
    let understood = (1..tokens.len()).rev().find(|&end| {
        let filter = describe(text, &tokens[..end], scope);
        filter.is_ok_and(|filter| filter.all || !filter.is_empty())
    });
    let mut from = understood.unwrap_or(marker);
    while from + 1 < tokens.len() && tokens[from].is_any(&[",", "und", "and"]) {
        from += 1;
    }
    raw(text, &tokens[from..])
}

#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    Missing(Missing),
    /// Somebody has to look which objects contain this.
    Search(String),
}

impl From<Missing> for Trouble {
    fn from(missing: Missing) -> Self {
        Trouble::Missing(missing)
    }
}

/// `sie`, `diese Notiz`, `die neue Sammlung`, `beide`. Nothing if it is none
/// of these.
fn pronoun(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Result<Vec<Found>, Trouble> {
    let rest = match tokens {
        [article, rest @ ..] if article.is_any(ARTICLES) && !rest.is_empty() => rest,
        _ => tokens,
    };
    let new = rest[0].is_any(NEW);
    let kind = match (tokens, rest) {
        ([one], _) if one.is_any(PRONOUNS) => None,
        (_, [this, noun]) if new || this.is_any(THIS) => match kind_word(noun) {
            Some((kind, false)) => Some(kind),
            _ => return Ok(Vec::new()),
        },
        // `diese hier`
        (_, [this, here]) if this.is_any(PRONOUNS) && here.is_any(&["hier", "here"]) => None,
        // `die Notiz`: the one just mentioned or in view.
        ([article, noun], _) if article.is_any(ARTICLES) => match kind_word(noun) {
            Some((kind, false)) => Some(kind),
            _ => return Ok(Vec::new()),
        },
        _ => return Ok(Vec::new()),
    };
    let fits =
        |own: &str| kind.is_none_or(|kind| kind_matches(kind, own)) && accepts(want.kinds, own);
    let explicit = tokens
        .first()
        .is_some_and(|t| t.is_any(THIS) || t.is_any(PRONOUNS));
    let score = 97;
    match scope.last {
        Some(Target::Step(step, own)) => {
            let good = own.as_deref().is_none_or(fits)
                && (own.is_some() || !want.kinds.iter().any(|kind| kind == COLLECTION));
            if good {
                return Ok(alloc::vec![Found {
                    target: Target::Step(*step, own.clone()),
                    ..Found::new(Vec::new(), score)
                }]);
            }
        }
        Some(Target::Objects(all)) if !new => {
            let good = |id: &ObjectId| scope.index.get(*id).is_some_and(|entry| fits(&entry.kind));
            if !all.is_empty() && all.iter().all(good) {
                return Ok(alloc::vec![Found::new(all.clone(), score)]);
            }
        }
        _ => {}
    }
    // `Neue Notiz` is also a name, and `Diese Notiz` could be one.
    let mut found = Vec::new();
    if tokens.len() > 1 {
        let name = raw(text, if new { rest } else { tokens });
        let named = scope.index.exact(&name, |entry| usable(entry, None, want));
        found = ambiguous(&named, scope);
    }
    let focus = scope.focus.and_then(|id| scope.index.get(id));
    if let Some(entry) = focus.filter(|entry| !new && fits(&entry.kind)) {
        let seen = Found::new(alloc::vec![entry.id], score);
        if !found.iter().any(|other| other.target == seen.target) {
            found.push(seen);
        }
    }
    match kind {
        // `die Notiz` can still be the only one.
        Some(_) if !explicit && !new => Ok(found),
        _ if found.is_empty() => Err(Missing::NoFocus.into()),
        _ => Ok(found),
    }
}

/// `A und B`, `A, B und C`: every part has to be found. Several meanings if
/// one of the names has several.
fn list(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Option<Result<Vec<Found>, Trouble>> {
    let is_and = |token: &Token| token.is_any(&["und", "and", ",", "sowie", "&", "dann", "then"]);
    let parts: Vec<&[Token]> = tokens
        .split(is_and)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 || parts.len() > MAX_PARTS {
        return None;
    }
    let mut found = Vec::new();
    for part in parts {
        match single(text, part, want, scope) {
            Ok(own) => found.push((part, own)),
            Err(trouble) => return Some(Err(trouble)),
        }
    }
    together(text, found, scope)
}

/// Parts of a list that may be named.
const MAX_PARTS: usize = 50;

type Part<'t> = (&'t [Token], Vec<Found>);

/// The objects of all parts, one meaning for each combination of names.
fn together(
    text: &str,
    parts: Vec<Part<'_>>,
    scope: &Scope<'_>,
) -> Option<Result<Vec<Found>, Trouble>> {
    let mut meanings = alloc::vec![Found::new(Vec::new(), 100)];
    // A part said `in …`, `aus …`: what follows is easily meant as one more.
    let mut scoped = false;
    for (part, found) in parts {
        if found.is_empty() {
            return None;
        }
        let collection = |found: &Found| match &found.target {
            Target::Objects(all) => all.iter().any(|id| {
                let entry = scope.index.get(*id);
                entry.is_some_and(Entry::is_collection)
            }),
            Target::Step(..) => false,
        };
        let called = part
            .iter()
            .any(|token| kind_word(token).is_some_and(|k| k.0 == COLLECTION));
        // `aus A und Resien` with a typing error is not the collection `Reisen`.
        let described = found.iter().any(|found| found.filter.is_some());
        if scoped && !called && !described && scope.changes && found.iter().any(collection) {
            return Some(Err(Missing::Collection(raw(text, part)).into()));
        }
        let mut more: Vec<Found> = Vec::new();
        for before in &meanings {
            for own in &found {
                let (Target::Objects(all), Target::Objects(own_all)) =
                    (&before.target, &own.target)
                else {
                    return None;
                };
                let mut all = all.clone();
                all.extend(own_all);
                let mut seen = BTreeSet::new();
                all.retain(|id| seen.insert(*id));
                more.push(Found {
                    // `Notizen in A und Ideen` is shown before it runs.
                    guess: before.guess || own.guess || scoped,
                    ..Found::new(all, before.score.min(own.score))
                });
            }
        }
        // Whoever cannot see all of them must not get one of them.
        if more.len() > MAX_MEANINGS {
            return Some(Err(Missing::Several(raw(text, part)).into()));
        }
        meanings = more;
        scoped |= says_where(part)
            || describe(text, part, scope).is_ok_and(|filter| filter.collection.is_some());
    }
    Some(Ok(meanings))
}

/// One name or one description.
fn single(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Result<Vec<Found>, Trouble> {
    // A name that looks like a description is still a name.
    if let [one] = tokens
        && one.kind == Kind::Quoted
    {
        return named(text, tokens, None, want, scope);
    }
    let exact = scope
        .index
        .find(&raw(text, tokens), |entry| usable(entry, None, want));
    if exact.first().is_some_and(|best| best.score == 100) && kind_word(&tokens[0]).is_none() {
        return Ok(ambiguous(&exact, scope));
    }
    match describe(text, tokens, scope) {
        Ok(filter) if filter.all || !filter.is_empty() => return described(filter, want, scope),
        Err(Some(collection)) => return Err(Missing::Collection(collection).into()),
        _ => {}
    }
    let mut rest = tokens;
    while let [first, more @ ..] = rest
        && first.is_any(ARTICLES)
        && !more.is_empty()
    {
        rest = more;
    }
    // Kind before or behind the name.
    let mut kind = None;
    if let [first, more @ ..] = rest
        && let Some((pattern, _)) = kind_word(first)
        && !more.is_empty()
    {
        kind = Some(pattern);
        rest = more;
        while let [first, more @ ..] = rest
            && (first.is_any(&[
                "namens", "called", "named", "mit", "dem", "namen", "titel", "with", "the", "name",
                "title",
            ]))
            && !more.is_empty()
        {
            rest = more;
        }
    } else if let [more @ .., last] = rest
        && let Some((pattern, _)) = kind_word(last)
        && !more.is_empty()
    {
        kind = Some(pattern);
        rest = more;
    }
    if let ([only], None) = (rest, kind)
        && let Some((pattern, _)) = kind_word(only)
    {
        // `die Notiz`: the only one there is.
        let all: Vec<ObjectId> = scope
            .index
            .entries()
            .iter()
            .filter(|entry| usable(entry, Some(pattern), want))
            .map(|entry| entry.id)
            .take(2)
            .collect();
        return match all.as_slice() {
            [one] => Ok(alloc::vec![Found::new(alloc::vec![*one], 85)]),
            _ => Err(Missing::NoFocus.into()),
        };
    }
    let result = named(text, rest, kind, want, scope);
    if result.is_ok() {
        return result;
    }
    // `Einkauf aus Zuhause`, `die Notiz Einkauf von gestern`
    for at in (1..rest.len()).rev() {
        let mut filter = Filter {
            kind,
            ..Filter::default()
        };
        if qualifiers(text, &rest[at..], &mut filter, scope).is_ok() && !filter.is_empty() {
            let name = raw(text, &rest[..at]);
            let mut found = scope.index.find(&name, |entry| {
                usable(entry, kind, want) && filter.fits(entry, scope, want)
            });
            // `Lösche Einkauf zu Weihnachten` is not about just any `Einkauf`.
            if scope.changes && filter.text.is_some() && !found.is_empty() {
                let about = filter.objects(scope, want).map_err(Trouble::Search)?;
                found.retain(|found| about.contains(&scope.index.entries()[found.entry].id));
            }
            if !found.is_empty() {
                return Ok(ambiguous(&found, scope));
            }
        }
    }
    // `Einkaufsnotiz`
    if let [one] = rest
        && let Some((name, pattern)) = compound(&one.norm)
    {
        let found = scope
            .index
            .find(name, |entry| usable(entry, Some(pattern), want));
        if found.first().is_some_and(|best| best.score >= 90) {
            return Ok(ambiguous(&found, scope));
        }
    }
    result
}

/// The objects that fit a description; for each of several collections with the
/// same name.
fn described(
    mut filter: Filter,
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Result<Vec<Found>, Trouble> {
    let twins = core::mem::take(&mut filter.twins);
    let score = if filter.fit == 0 {
        96
    } else {
        filter.fit.min(96)
    };
    let guess = scope.changes && filter.searches();
    let mut out: Vec<Found> = Vec::new();
    for twin in core::iter::once(None).chain(twins.into_iter().map(Some)) {
        filter.collection = twin.or(filter.collection);
        let objects = filter.objects(scope, want).map_err(Trouble::Search)?;
        match objects.len() {
            0 => {}
            count if count > MAX_OBJECTS => return Err(Missing::TooMany.into()),
            count if count > 1 && filter.one => {
                let each = objects.into_iter();
                out.extend(each.map(|id| Found {
                    guess,
                    ..Found::new(alloc::vec![id], score.min(90))
                }));
            }
            _ => out.push(Found {
                set: filter.count.is_none_or(|(count, _)| count > 1),
                guess,
                filter: Some(Box::new(filter.clone())),
                ..Found::new(objects, score)
            }),
        }
    }
    match out.is_empty() {
        true => Err(Missing::Nothing.into()),
        false => Ok(out),
    }
}

fn usable(entry: &Entry, kind: Option<&str>, want: &Want<'_>) -> bool {
    entry.is_meant(want.kinds)
        && want
            .recovery
            .is_none_or(|recovery| recovery == entry.recovery)
        && accepts(want.kinds, &entry.kind)
        && kind.is_none_or(|kind| kind_matches(kind, &entry.kind))
}

fn named(
    text: &str,
    tokens: &[Token],
    kind: Option<&str>,
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Result<Vec<Found>, Trouble> {
    let name = raw(text, tokens);
    if name == crate::dialogue::BOUND
        && let Some(id) = scope.bound
    {
        return Ok(alloc::vec![Found::new(alloc::vec![id], 100)]);
    }
    let mut found = scope.index.find(&name, |entry| usable(entry, kind, want));
    found.retain(|found| found.score >= CERTAIN);
    if found.is_empty() {
        return Err(Missing::Name {
            text: name,
            explicit: kind.is_some() || tokens.iter().any(|t| t.kind == Kind::Quoted),
        }
        .into());
    }
    Ok(ambiguous(&found, scope))
}

/// All that are as good as the best one, and others if none is really good.
fn ambiguous(found: &[crate::index::Match], scope: &Scope<'_>) -> Vec<Found> {
    let best = found.first().map_or(0, |found| found.score);
    let least = if best >= 95 {
        best
    } else {
        best.saturating_sub(8)
    };
    found
        .iter()
        .take_while(|found| found.score >= least)
        .map(|found| {
            let id = scope.index.entries()[found.entry].id;
            Found::new(alloc::vec![id], found.score)
        })
        .collect()
}

/// Reads a description of objects from its first to its last word. `Err(None)`
/// if it is none; the error names a collection if only that is missing.
pub fn describe(text: &str, tokens: &[Token], scope: &Scope<'_>) -> Result<Filter, Option<String>> {
    describe_joined(text, tokens, scope, true)
}

/// A description in a list of exceptions: `und` begins the next one.
pub(crate) fn describe_item(
    text: &str,
    tokens: &[Token],
    scope: &Scope<'_>,
) -> Result<Filter, Option<String>> {
    describe_joined(text, tokens, scope, false)
}

fn describe_joined(
    text: &str,
    tokens: &[Token],
    scope: &Scope<'_>,
    join: bool,
) -> Result<Filter, Option<String>> {
    let mut filter = Filter::default();
    let mut at = 0;
    while any(tokens.get(at), ARTICLES) {
        at += 1;
    }
    if any(tokens.get(at), ALL) {
        filter.all = true;
        // `alles` and `everything` say it all themselves.
        filter.bare = !any(tokens.get(at), EVERYTHING);
        at += 1;
        while any(tokens.get(at), ARTICLES)
            || any(tokens.get(at), &["of", "von"]) && any(tokens.get(at + 1), ARTICLES)
        {
            at += 1;
        }
    }
    // Words in front of the noun, in any order: `drei zuletzt geänderten`,
    // `gestern erstellten`, `gelöschten`.
    let mut order = None;
    let mut count = None;
    loop {
        let token = tokens.get(at);
        if let Some(noun) = token
            && kind_word(noun).is_some()
        {
            break;
        }
        let time = parse(&tokens[at..], &scope.clock).filter(|(_, length)| {
            let next = tokens.get(at + length);
            any(next, CREATED) || any(next, CHANGED) || next.is_some_and(|t| kind_word(t).is_some())
        });
        if let Some((range, length)) = time {
            filter.range = Some(range);
            at += length;
        } else if any(token, NEWEST) {
            order = Some(Order::Newest);
            at += 1;
        } else if any(token, OLDEST) {
            order = Some(Order::Oldest);
            at += 1;
        } else if any(token, LARGEST) {
            order = Some(Order::Largest);
            at += 1;
        } else if any(token, SMALLEST) {
            order = Some(Order::Smallest);
            at += 1;
        } else if any(token, sets::UNTAGGED) {
            filter.untagged = true;
            at += 1;
        } else if any(token, &["zuletzt", "most", "recently", "kuerzlich"]) {
            order = Some(Order::Newest);
            at += 1;
        } else if any(token, CREATED) {
            filter.created = Some(true);
            at += 1;
        } else if any(token, CHANGED) {
            filter.created = Some(false);
            at += 1;
        } else if any(token, DELETED) {
            filter.recovery = Some(true);
            at += 1;
        } else if any(token, &["beiden", "both"]) {
            count = Some(2);
            at += 1;
        } else if let Some(n) = token.and_then(number)
            && (order.is_some()
                || tokens.get(at + 1).is_some_and(|t| {
                    t.is("zuletzt")
                        || [NEWEST, OLDEST, LARGEST, SMALLEST]
                            .iter()
                            .any(|words| t.is_any(words))
                }))
        {
            count = Some(n.clamp(0, MAX_OBJECTS as i64) as usize);
            at += 1;
        } else {
            break;
        }
    }
    let mut plural = false;
    if let Some((pattern, many)) = tokens.get(at).and_then(kind_word) {
        filter.kind = Some(pattern).filter(|pattern| *pattern != "*");
        filter.bare = false;
        plural = many;
        at += 1;
        // `Notizen` alone is a set, `Notiz Einkauf` is not.
        filter.all |= many;
        filter.one = !filter.all && order.is_none();
        // `Sammlung Dezember` is a name, `Notiz vom Dezember` is not.
        let linked =
            any(tokens.get(at), LINKS) || any(tokens.get(at), ABOUT) || any(tokens.get(at), IN);
        if filter.one && !linked && parse(&tokens[at..], &scope.clock).is_some() {
            return Err(None);
        }
    } else if !filter.all && order.is_none() && filter.is_empty() {
        // `Tragflächen` is a name, `über Tragflächen` is not.
        let about = any(tokens.get(at), ABOUT) || any(tokens.get(at), IN);
        if !about {
            return Err(None);
        }
    }
    if let Some(order) = order {
        // `die größten Objekte` says not how many.
        if order.by_size() && plural && count.is_none() {
            return Err(None);
        }
        let one = if plural && count.is_none() {
            MAX_OBJECTS
        } else {
            1
        };
        filter.count = Some((count.unwrap_or(one), order));
    }
    let read = qualify(text, &tokens[at..], &mut filter, scope, join);
    // `die Notiz in Rot` can still be a name.
    let is_set = filter.all || filter.count.is_some();
    read.map_err(|collection| collection.filter(|_| is_set))?;
    match filter.one && filter.is_empty() {
        true => Err(None),
        false => Ok(filter),
    }
}

/// Whether the words pick objects out of all there are, `alle Notizen` or `die
/// letzte Notiz`, so that a collection behind them says which.
pub fn is_choice(text: &str, tokens: &[Token], scope: &Scope<'_>) -> bool {
    let filter = describe(text, trim(tokens), scope);
    filter.is_ok_and(|filter| filter.all || filter.count.is_some())
}

const ABOUT: &[&str] = &[
    "ueber",
    "zu",
    "zum",
    "zur",
    "about",
    "regarding",
    "bezueglich",
    "mit",
    "containing",
    "mentioning",
    "with",
    "on",
];
const LINKS: &[&str] = &[
    "von", "vom", "seit", "of", "since", "am", "vor", "before", "after", "nach", "bis", "until",
    "die", "which", "that",
];
pub(crate) const IN: &[&str] = &["in", "im", "aus", "from", "inside", "innerhalb"];

/// `Einkauf aus Reisen`: whether or not the place is one, a name after it is
/// easily meant as another.
pub fn says_where(tokens: &[Token]) -> bool {
    tokens
        .iter()
        .any(|token| token.is_any(IN) || token.is_any(&["von", "of", "out"]))
}

const AND: &[&str] = &["und", "and", ",", "sowie", "&"];

/// `und B`, `, aus B`, `und der Sammlung B`: the next collection and how many
/// words it takes. `und die Sammlung B` is the collection itself.
fn further_collection(
    text: &str,
    tokens: &[Token],
    scope: &Scope<'_>,
) -> Result<Option<(ObjectId, usize)>, Option<String>> {
    if !any(tokens.first(), AND) {
        return Ok(None);
    }
    let mut at = 1;
    while any(tokens.get(at), IN) || any(tokens.get(at), &["der", "dem", "of"]) {
        at += 1;
    }
    if tokens
        .get(at)
        .and_then(kind_word)
        .is_some_and(|k| k.0 == COLLECTION)
        && tokens.len() > at + 1
    {
        at += 1;
    }
    let name = &tokens[at..];
    let least = if scope.changes { SAME } else { SIMILAR };
    for length in (1..=name.len()).rev() {
        if name[length - 1].kind == Kind::Mark {
            continue;
        }
        let found = scope.index.find(&raw(text, &name[..length]), |entry| {
            entry.is_collection() && !entry.recovery
        });
        let Some(best) = found.first().filter(|best| best.score >= least) else {
            continue;
        };
        // Several of that name: nobody knows which.
        if found.get(1).is_some_and(|other| other.score == best.score) {
            return Err(Some(raw(text, &name[..length])));
        }
        let id = scope.index.entries()[best.entry].id;
        return Ok(Some((id, at + length)));
    }
    Ok(None)
}

/// Reads what follows the noun. An error if there is something left, with its
/// name if it should be a collection.
fn qualifiers(
    text: &str,
    tokens: &[Token],
    filter: &mut Filter,
    scope: &Scope<'_>,
) -> Result<(), Option<String>> {
    qualify(text, tokens, filter, scope, true)
}

/// [`qualifiers`] of an exception: `und` does not go on with it.
pub(crate) fn relative_qualifiers(
    text: &str,
    tokens: &[Token],
    filter: &mut Filter,
    scope: &Scope<'_>,
) -> Result<(), Option<String>> {
    qualify(text, tokens, filter, scope, false)
}

fn qualify(
    text: &str,
    tokens: &[Token],
    filter: &mut Filter,
    scope: &Scope<'_>,
    join: bool,
) -> Result<(), Option<String>> {
    let mut rest = trim(tokens);
    let marked = sets::first_marker(rest).is_some();
    // `die Tragflächen enthalten`: the verb at the end only closes the clause.
    if let [more @ .., last] = rest
        && last.is_any(CLAUSE_VERBS)
        && !more.is_empty()
    {
        if last.is_any(&["heissen", "heisst"])
            && let [first, name @ ..] = more
            && first.is_any(ARTICLES)
            && !name.is_empty()
        {
            filter.name = Some(key(&raw(text, name)));
            return Ok(());
        }
        if last.is_any(&[
            "enthalten",
            "enthaelt",
            "erwaehnen",
            "erwaehnt",
            "behandeln",
        ]) && let [first, about @ ..] = more
            && first.is_any(ARTICLES)
            && !about.is_empty()
        {
            filter.text = Some(raw(text, about));
            return Ok(());
        }
        rest = more;
    }
    while let [first, more @ ..] = rest {
        // `…, aber nicht die in Archiv`
        let but = first.is(",") && more.first().is_some_and(|t| t.is_any(&["aber", "but"]));
        let skip = first.is(",")
            || first.is_any(&[
                "die", "das", "der", "which", "that", "ich", "i", "wurden", "were", "sind", "are",
            ]) && !more.is_empty()
            // `und nicht in Archiv`, `was älter ist`.
            || marked
                && (join && first.is_any(&["und", "and"]) && sets::goes_on(more)
                    || first.is_any(&["was"]) && !more.is_empty()
                    || first.is_any(CLAUSE_VERBS)
                    || first.is_any(&["have", "has", "hat"]));
        if skip || but {
            rest = more;
            continue;
        }
        match sets::condition(text, rest, filter, scope) {
            Some(Ok(used)) => {
                rest = &rest[used..];
                continue;
            }
            Some(Err(missing)) => return Err(missing),
            None => {}
        }
        if first.is_any(CREATED) {
            filter.created = Some(true);
            rest = more;
            continue;
        }
        if first.is_any(CHANGED) {
            filter.created = Some(false);
            rest = more;
            continue;
        }
        if first.is_any(DELETED) {
            filter.recovery = Some(true);
            rest = more;
            continue;
        }
        if filter.range.is_none()
            && let Some((range, length)) = parse(rest, &scope.clock)
        {
            filter.range = Some(range);
            rest = &rest[length..];
            continue;
        }
        // Name and tag: `mit dem Namen X`, `mit dem Tag X`, `namens X`.
        let end = sets::topic_end(more);
        let (mut inner, after) = more.split_at(end);
        while any(
            inner.first(),
            &["dem", "der", "the", "a", "im", "in", "thema"],
        ) && inner.len() > 1
        {
            inner = &inner[1..];
        }
        if first.is_any(&["namens", "called", "named", "tagged"]) && !inner.is_empty() {
            let value = Some(key(&raw(text, inner)));
            match first.is("tagged") {
                true => filter.tag = value,
                false => filter.name = value,
            }
            rest = after;
            continue;
        }
        if first.is_any(&["mit", "with"])
            && let [what, name @ ..] = inner
            && !name.is_empty()
        {
            if what.is_any(&["namen", "titel", "name", "title"]) {
                filter.name = Some(key(&raw(text, name)));
                rest = after;
                continue;
            }
            if what.is_any(&["tag", "schlagwort", "label"]) {
                filter.tag = Some(key(&raw(text, name)));
                rest = after;
                continue;
            }
            if let [.., im, title] = inner
                && im.is_any(&["im", "in"])
                && title.is_any(&["namen", "titel", "name", "title"])
            {
                filter.name = Some(key(&raw(text, &inner[..inner.len() - 2])));
                rest = after;
                continue;
            }
        }
        // A place may be followed by a condition: that is not part of it.
        let inner = if first.is_any(IN) {
            let mut inner = more;
            while any(inner.first(), &["dem", "der", "the", "a"]) && inner.len() > 1 {
                inner = &inner[1..];
            }
            inner
        } else {
            inner
        };
        if first.is_any(IN) && !inner.is_empty() {
            if inner.len() == 1 && inner[0].is_any(RECOVERY) {
                filter.recovery = Some(true);
                return Ok(());
            }
            // The longest name of a collection; more may follow.
            let mut name = inner;
            while let [first, more @ ..] = name
                && first.is_any(ARTICLES)
                && more
                    .first()
                    .and_then(kind_word)
                    .is_some_and(|k| k.0 == COLLECTION)
            {
                name = more;
            }
            if name
                .first()
                .and_then(kind_word)
                .is_some_and(|k| k.0 == COLLECTION)
                && name.len() > 1
            {
                name = &name[1..];
            }
            let least = if scope.changes { SAME } else { SIMILAR };
            let found = (1..=name.len()).rev().find_map(|length| {
                // `Reisen,` is no name: the comma says that more follow.
                if name[length - 1].kind == Kind::Mark {
                    return None;
                }
                let found = scope.index.find(&raw(text, &name[..length]), |entry| {
                    entry.is_collection() && !entry.recovery
                });
                let best = found.first().filter(|best| best.score >= least)?.score;
                Some((found, best, length))
            });
            let Some((found, best, length)) = found else {
                return Err(Some(raw(text, name)));
            };
            let same = found.iter().take_while(|other| other.score == best);
            let mut ids = same.map(|other| scope.index.entries()[other.entry].id);
            filter.collection = ids.next();
            filter.twins = ids.collect();
            filter.fit = best;
            rest = &name[length..];
            // `aus A und B`: more collections, never things to change.
            while let Some((id, length)) = further_collection(text, rest, scope)? {
                if !filter.twins.is_empty() {
                    return Err(Some(raw(text, name)));
                }
                filter.also.push(id);
                rest = &rest[length..];
            }
            continue;
        }
        if first.is_any(ABOUT) && !inner.is_empty() {
            // Time and collection may stand behind: `über Rom von gestern`.
            for length in (1..=inner.len()).rev() {
                let mut tail = filter.clone();
                let topic = trim(&inner[..length]);
                if topic.is_empty() {
                    continue;
                }
                let complete = length == inner.len();
                if complete && inner.len() > 1 {
                    // Try to split first; the whole is the last resort.
                    continue;
                }
                if complete
                    || qualify(text, &inner[length..], &mut tail, scope, join).is_ok()
                        && tail != *filter
                {
                    *filter = tail;
                    filter.text = Some(raw(text, topic));
                    break;
                }
            }
            if filter.text.is_none() {
                filter.text = Some(raw(text, trim(inner)));
            }
            rest = after;
            continue;
        }
        return Err(None);
    }
    Ok(())
}
