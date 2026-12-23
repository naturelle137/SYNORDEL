//! From words to objects: `die letzte Notiz`, `alle Notizen von heute`,
//! `Einkauf`, `diese`, `alles über Tragflächen`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_action_kit::kind_matches;
use synordel_contracts::common::ObjectId;

use crate::index::{CERTAIN, COLLECTION, Entry, Index};
use crate::moments::{Clock, Range, number, parse};
use crate::words::{Kind, Token, key};

/// Objects one reference may stand for.
pub const MAX_OBJECTS: usize = 500;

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
    /// The description fits nothing.
    Nothing,
    /// `diese` without an object in view.
    NoFocus,
    TooMany,
    /// The words do not refer to an object.
    NotOne,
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
    "neue",
    "neuen",
    "neues",
    "new",
    "geoeffnete",
    "geoeffneten",
    "offene",
    "offenen",
    "open",
    "selected",
    "ausgewaehlte",
    "ausgewaehlten",
];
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
const CHANGED: &[&str] = &[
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

/// Description of a set, as `alle Notizen von heute aus Arbeit`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// Pattern of the kind.
    pub kind: Option<&'static str>,
    pub range: Option<Range>,
    /// `erstellt` or `geändert`; `None` = both.
    pub created: Option<bool>,
    pub collection: Option<ObjectId>,
    pub loose: bool,
    pub recovery: Option<bool>,
    /// Words in name or content.
    pub text: Option<String>,
    pub name: Option<String>,
    pub tag: Option<String>,
    /// How many, and whether the newest or the oldest.
    pub count: Option<(usize, bool)>,
    /// `alle`, or a plural.
    pub all: bool,
    /// `die Notiz von gestern`: one of them is meant.
    pub one: bool,
}

impl Filter {
    fn is_empty(&self) -> bool {
        Filter {
            kind: None,
            all: false,
            one: false,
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
        if let Some(collection) = self.collection
            && !scope.index.contains(collection, entry.id)
        {
            return false;
        }
        if self.loose && (entry.is_collection() || scope.index.in_any_collection(entry.id)) {
            return false;
        }
        if let Some(name) = &self.name
            && !entry.key().contains(name.as_str())
        {
            return false;
        }
        if let Some(tag) = &self.tag
            && !entry.tags.contains(tag)
        {
            return false;
        }
        true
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
        if let Some(text) = &self.text {
            let found = (scope.search)(text).ok_or_else(|| text.clone())?;
            let words: Vec<String> = key(text).split(' ').map(ToString::to_string).collect();
            fitting.retain(|entry| {
                found.contains(&entry.id)
                    || words.iter().all(|word| entry.key().contains(word.as_str()))
            });
        }
        let time = |entry: &Entry| match self.created {
            Some(true) => entry.created,
            _ => entry.modified,
        };
        fitting.sort_by(|a, b| time(b).cmp(&time(a)).then(a.id.cmp(&b.id)));
        if let Some((count, newest)) = self.count {
            if !newest {
                fitting.reverse();
            }
            fitting.truncate(count);
        }
        Ok(fitting.into_iter().map(|entry| entry.id).collect())
    }
}

fn accepts(kinds: &[String], kind: &str) -> bool {
    kinds.is_empty() || kinds.iter().any(|pattern| kind_matches(pattern, kind))
}

/// Text of tokens as the user wrote it, without quotation marks around it.
pub fn raw(text: &str, tokens: &[Token]) -> String {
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
    if tokens.is_empty() || tokens.iter().any(|token| token.is_any(NEGATIONS)) {
        return Err(Missing::NotOne.into());
    }
    if let Some(found) = pronoun(tokens, want, scope)? {
        return Ok(alloc::vec![found]);
    }
    // `Einkauf und Urlaub` may be one name.
    let whole = single(text, tokens, want, scope);
    let clear =
        matches!(&whole, Ok(found) if found.first().is_some_and(|f| f.score >= 90 || f.set));
    if clear || matches!(whole, Err(Trouble::Search(_))) {
        return whole;
    }
    match list(text, tokens, want, scope) {
        Some(found) => Ok(alloc::vec![found?]),
        None => whole,
    }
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

/// `sie`, `diese Notiz`, `die neue Sammlung`, `beide`.
fn pronoun(tokens: &[Token], want: &Want<'_>, scope: &Scope<'_>) -> Result<Option<Found>, Trouble> {
    let rest = match tokens {
        [article, rest @ ..] if article.is_any(ARTICLES) && !rest.is_empty() => rest,
        _ => tokens,
    };
    let kind = match (tokens, rest) {
        ([one], _) if one.is_any(PRONOUNS) => None,
        (_, [this, noun]) if this.is_any(THIS) => match kind_word(noun) {
            Some((kind, false)) => Some(kind),
            _ => return Ok(None),
        },
        // `diese hier`
        (_, [this, here]) if this.is_any(PRONOUNS) && here.is_any(&["hier", "here"]) => None,
        // `die Notiz`: the one just mentioned or in view.
        ([article, noun], _) if article.is_any(ARTICLES) => match kind_word(noun) {
            Some((kind, false)) => Some(kind),
            _ => return Ok(None),
        },
        _ => return Ok(None),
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
                return Ok(Some(Found {
                    target: Target::Step(*step, own.clone()),
                    score,
                    set: false,
                }));
            }
        }
        Some(Target::Objects(all)) => {
            let good = |id: &ObjectId| scope.index.get(*id).is_some_and(|entry| fits(&entry.kind));
            if !all.is_empty() && all.iter().all(good) {
                return Ok(Some(Found {
                    target: Target::Objects(all.clone()),
                    score,
                    set: false,
                }));
            }
        }
        None => {}
    }
    let focus = scope.focus.and_then(|id| scope.index.get(id));
    if let Some(entry) = focus
        && fits(&entry.kind)
    {
        return Ok(Some(Found {
            target: Target::Objects(alloc::vec![entry.id]),
            score,
            set: false,
        }));
    }
    match kind {
        // `die Notiz` can still be the only one.
        Some(_) if !explicit => Ok(None),
        _ => Err(Missing::NoFocus.into()),
    }
}

/// `A und B`, `A, B und C`: every part has to be found.
fn list(
    text: &str,
    tokens: &[Token],
    want: &Want<'_>,
    scope: &Scope<'_>,
) -> Option<Result<Found, Trouble>> {
    let is_and = |token: &Token| token.is_any(&["und", "and", ",", "sowie", "&", "dann", "then"]);
    let parts: Vec<&[Token]> = tokens
        .split(is_and)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 || parts.len() > 50 {
        return None;
    }
    let mut objects = Vec::new();
    let mut score = 100;
    for part in parts {
        let found = match single(text, part, want, scope) {
            Ok(found) => found,
            Err(trouble) => return Some(Err(trouble)),
        };
        let best = found.into_iter().next()?;
        let Target::Objects(all) = best.target else {
            return None;
        };
        score = score.min(best.score);
        for id in all {
            if !objects.contains(&id) {
                objects.push(id);
            }
        }
    }
    Some(Ok(Found {
        target: Target::Objects(objects),
        score,
        set: false,
    }))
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
    if let Some(filter) = describe(text, tokens, scope)
        && (filter.all || !filter.is_empty())
    {
        let objects = filter.objects(scope, want).map_err(Trouble::Search)?;
        return match objects.len() {
            0 => Err(Missing::Nothing.into()),
            count if count > MAX_OBJECTS => Err(Missing::TooMany.into()),
            count if count > 1 && filter.one => Ok(objects
                .into_iter()
                .take(4)
                .map(|id| Found {
                    target: Target::Objects(alloc::vec![id]),
                    score: 90,
                    set: false,
                })
                .collect()),
            _ => Ok(alloc::vec![Found {
                target: Target::Objects(objects),
                score: 96,
                set: filter.count.is_none_or(|(count, _)| count > 1),
            }]),
        };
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
            [one] => Ok(alloc::vec![Found {
                target: Target::Objects(alloc::vec![*one]),
                score: 85,
                set: false,
            }]),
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
        if qualifiers(text, &rest[at..], &mut filter, scope) && !filter.is_empty() {
            let name = raw(text, &rest[..at]);
            let found = scope.index.find(&name, |entry| {
                usable(entry, kind, want) && filter.fits(entry, scope, want)
            });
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
        .take(5)
        .map(|found| Found {
            target: Target::Objects(alloc::vec![scope.index.entries()[found.entry].id]),
            score: found.score,
            set: false,
        })
        .collect()
}

/// Reads a description of objects from its first to its last word.
pub fn describe(text: &str, tokens: &[Token], scope: &Scope<'_>) -> Option<Filter> {
    let mut filter = Filter::default();
    let mut at = 0;
    while any(tokens.get(at), ARTICLES) {
        at += 1;
    }
    if any(tokens.get(at), ALL) {
        filter.all = true;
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
            order = Some(true);
            at += 1;
        } else if any(token, OLDEST) {
            order = Some(false);
            at += 1;
        } else if any(token, &["zuletzt", "most", "recently", "kuerzlich"]) {
            order = Some(true);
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
                || tokens
                    .get(at + 1)
                    .is_some_and(|t| t.is_any(NEWEST) || t.is_any(OLDEST) || t.is("zuletzt")))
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
        plural = many;
        at += 1;
        // `Notizen` alone is a set, `Notiz Einkauf` is not.
        filter.all |= many;
        filter.one = !filter.all && order.is_none();
        // `Sammlung Dezember` is a name, `Notiz vom Dezember` is not.
        let linked =
            any(tokens.get(at), LINKS) || any(tokens.get(at), ABOUT) || any(tokens.get(at), IN);
        if filter.one && !linked && parse(&tokens[at..], &scope.clock).is_some() {
            return None;
        }
    } else if !filter.all && order.is_none() && filter.is_empty() {
        // `Tragflächen` is a name, `über Tragflächen` is not.
        let about = any(tokens.get(at), ABOUT) || any(tokens.get(at), IN);
        if !about {
            return None;
        }
    }
    if let Some(newest) = order {
        let one = if plural && count.is_none() {
            MAX_OBJECTS
        } else {
            1
        };
        filter.count = Some((count.unwrap_or(one), newest));
    }
    let good = qualifiers(text, &tokens[at..], &mut filter, scope);
    (good && !(filter.one && filter.is_empty())).then_some(filter)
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
const IN: &[&str] = &["in", "im", "aus", "from", "inside", "innerhalb"];

/// Reads what follows the noun. False if there is something left.
fn qualifiers(text: &str, tokens: &[Token], filter: &mut Filter, scope: &Scope<'_>) -> bool {
    let mut rest = trim(tokens);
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
            return true;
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
            return true;
        }
        rest = more;
    }
    while let [first, more @ ..] = rest {
        let skip = first.is(",")
            || first.is_any(&[
                "die", "das", "der", "which", "that", "ich", "i", "wurden", "were", "sind", "are",
            ]) && !more.is_empty();
        if skip {
            rest = more;
            continue;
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
        if first.is_any(&["ohne", "without"])
            && matches!(more, [.., noun] if kind_word(noun).is_some_and(|k| k.0 == COLLECTION))
        {
            filter.loose = true;
            return true;
        }
        // Name and tag: `mit dem Namen X`, `mit dem Tag X`, `namens X`.
        let mut inner = more;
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
            return true;
        }
        if first.is_any(&["mit", "with"])
            && let [what, name @ ..] = inner
            && !name.is_empty()
        {
            if what.is_any(&["namen", "titel", "name", "title"]) {
                filter.name = Some(key(&raw(text, name)));
                return true;
            }
            if what.is_any(&["tag", "schlagwort", "label"]) {
                filter.tag = Some(key(&raw(text, name)));
                return true;
            }
            if let [.., im, title] = inner
                && im.is_any(&["im", "in"])
                && title.is_any(&["namen", "titel", "name", "title"])
            {
                filter.name = Some(key(&raw(text, &inner[..inner.len() - 2])));
                return true;
            }
        }
        if first.is_any(IN) && !inner.is_empty() {
            if inner.len() == 1 && inner[0].is_any(RECOVERY) {
                filter.recovery = Some(true);
                return true;
            }
            // The longest name of a collection; more may follow.
            let mut name = inner;
            if name
                .first()
                .and_then(kind_word)
                .is_some_and(|k| k.0 == COLLECTION)
                && name.len() > 1
            {
                name = &name[1..];
            }
            let found = (1..=name.len()).rev().find_map(|length| {
                let found = scope.index.find(&raw(text, &name[..length]), |entry| {
                    entry.is_collection() && !entry.recovery
                });
                let best = found.first().filter(|best| best.score >= 84)?;
                Some((scope.index.entries()[best.entry].id, length))
            });
            let Some((collection, length)) = found else {
                return false;
            };
            filter.collection = Some(collection);
            rest = &name[length..];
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
                    || qualifiers(text, &inner[length..], &mut tail, scope) && tail != *filter
                {
                    *filter = tail;
                    filter.text = Some(raw(text, topic));
                    return true;
                }
            }
            filter.text = Some(raw(text, trim(inner)));
            return true;
        }
        return false;
    }
    true
}
