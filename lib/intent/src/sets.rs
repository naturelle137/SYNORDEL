//! Conditions on sets of objects: `älter als eine Woche`, `außer den
//! Bildern`, `ohne Schlagwort`, `nicht in Archiv`.
//!
//! A sentence with such a word is read completely or not at all: what is left
//! out would widen what is changed. [`first_marker`] finds those words; where
//! one is, neither similar names nor new objects may stand in for the words.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::ObjectId;

use crate::index::Entry;
use crate::moments::{Clock, number, parse};
use crate::reference::{
    ARTICLES, CHANGED, COLLECTION_WORDS, Filter, IN, SAME, Scope, describe_item, kind_word, raw,
    relative_qualifiers,
};
use crate::words::{Kind, Token, key};

/// What a set is taken without.
#[derive(Clone, Debug, PartialEq)]
pub enum Without {
    /// Objects that fit this description.
    Filter(Box<Filter>),
    /// Objects that were named.
    Objects(Vec<ObjectId>),
}

const MARKERS: &[&str] = &[
    "ausser",
    "ausgenommen",
    "ausnahme",
    "except",
    "excluding",
    "exception",
    "but",
    "ohne",
    "without",
    "untagged",
    "ungetaggt",
    "ungetaggte",
    "ungetaggten",
    "unverschlagwortet",
    "unverschlagwortete",
    "unverschlagworteten",
    "nicht",
    "not",
    "aren't",
    "isn't",
    "haven't",
    "hasn't",
    "wasn't",
    "weren't",
    "kein",
    "keine",
    "keinem",
    "keinen",
    "keiner",
    "keines",
    "no",
    "groesste",
    "groessten",
    "groesstes",
    "groesster",
    "kleinste",
    "kleinsten",
    "kleinstes",
    "kleinster",
    "largest",
    "biggest",
    "smallest",
    "groesser",
    "kleiner",
    "larger",
    "smaller",
    "bigger",
];

pub(crate) const UNTAGGED: &[&str] = &[
    "untagged",
    "ungetaggt",
    "ungetaggte",
    "ungetaggten",
    "unverschlagwortet",
    "unverschlagwortete",
    "unverschlagworteten",
];
pub(crate) const OLDER: &[&str] = &["aelter", "older"];
pub(crate) const NEWER: &[&str] = &["neuer", "juenger", "newer", "younger"];
pub(crate) const THAN: &[&str] = &["als", "than"];
const BE: &[&str] = &["sind", "ist", "are", "is"];
pub(crate) const TAG_WORDS: &[&str] = &[
    "schlagwort",
    "schlagworte",
    "schlagwoerter",
    "tag",
    "tags",
    "label",
    "labels",
];
/// Words between the items of a list.
const AND: &[&str] = &["und", "and", ",", "oder", "or", "sowie", "noch", "nor", "&"];
const RELATIVE: &[&str] = &["die", "der", "das", "which", "that"];
/// Stands for objects of the set itself: `außer denen von heute`.
const THOSE: &[&str] = &["denen", "jenen", "those", "ones"];

fn is(tokens: &[Token], at: usize, words: &[&str]) -> bool {
    tokens.get(at).is_some_and(|token| token.is_any(words))
}

/// Where the first word is that limits or excludes.
pub fn first_marker(tokens: &[Token]) -> Option<usize> {
    (0..tokens.len()).find(|&at| {
        let next = |words: &[&str]| is(tokens, at + 1, words);
        is(tokens, at, MARKERS)
            || (is(tokens, at, OLDER) || is(tokens, at, NEWER))
                && (next(THAN) || next(BE) && is(tokens, at + 2, THAN))
            || is(tokens, at, &["bis"]) && next(&["auf"])
            || is(tokens, at, &["apart", "aside"]) && next(&["from"])
            || is(tokens, at, &["other"]) && next(&["than"])
            || is(tokens, at, &["mehr", "weniger", "more", "less"]) && next(THAN)
    })
}

/// Whether the words after `und` or a comma go on with a condition.
pub fn goes_on(tokens: &[Token]) -> bool {
    first_marker(&tokens[..tokens.len().min(4)]).is_some()
        || is(tokens, 0, IN)
        || is(tokens, 0, RELATIVE)
        || is(tokens, 0, &["seit", "since", "mit", "with"])
}

const SUPERLATIVES: &[&str] = &[
    "groesste",
    "groessten",
    "groesstes",
    "groesster",
    "kleinste",
    "kleinsten",
    "kleinstes",
    "kleinster",
    "largest",
    "biggest",
    "smallest",
];

/// Where the condition behind the noun begins, if there is one. `die
/// größten` stands in front of it.
pub fn behind_noun(tokens: &[Token]) -> usize {
    let mut from = 0;
    while let Some(at) = first_marker(&tokens[from..]).map(|at| from + at) {
        if !is(tokens, at, SUPERLATIVES) {
            return from + topic_end(&tokens[from..]);
        }
        from = at + 1;
    }
    tokens.len()
}

/// Where the words of a name or a topic end: at a condition, without the words
/// that lead to it.
pub fn topic_end(tokens: &[Token]) -> usize {
    let Some(mut end) = first_marker(tokens) else {
        return tokens.len();
    };
    let lead = |at: usize| {
        is(tokens, at, AND) || is(tokens, at, RELATIVE) || is(tokens, at, &["aber", "die"])
    };
    while end > 0 && lead(end - 1) {
        end -= 1;
    }
    end
}

/// `eine Woche`, `30 days`: that long before now. `gestern`, `2025`: then.
/// The moment and the words it takes; `after` for what has to be newer.
fn moment(tokens: &[Token], clock: &Clock, after: bool) -> Option<(i64, usize)> {
    let count = tokens.first().and_then(|token| {
        let one = token.is_any(&["ein", "eine", "einem", "einer", "eines", "one", "a", "an"]);
        if one { Some(1) } else { number(token) }
    });
    if let Some(count) = count
        && let Some(time) = tokens.get(1).and_then(|unit| clock.before(count, unit))
    {
        return Some((time, 2));
    }
    let (range, length) = parse(tokens, clock)?;
    let time = if after { range.to } else { range.from };
    Some((time?, length))
}

/// One condition at the start of `tokens`, added to `filter`; how many words it
/// takes. `None`: there is none. `Some(Err)`: there is one that is only half
/// understood.
pub fn condition(
    text: &str,
    tokens: &[Token],
    filter: &mut Filter,
    scope: &Scope<'_>,
) -> Option<Result<usize, Option<String>>> {
    let word = |at: usize, words: &[&str]| is(tokens, at, words);
    let clock = &scope.clock;

    // `älter als`, `newer than`, `älter sind als`.
    if word(0, OLDER) || word(0, NEWER) {
        let than = if word(1, BE) { 2 } else { 1 };
        if word(than, THAN) {
            let older = word(0, OLDER);
            let Some((time, length)) = moment(&tokens[than + 1..], clock, !older) else {
                return Some(Err(None));
            };
            let mut used = than + 1 + length;
            // `älter als eine Woche sind`
            if word(used, BE) {
                used += 1;
            }
            match older {
                true => filter.older = Some(filter.older.map_or(time, |t| t.min(time))),
                false => filter.newer = Some(filter.newer.map_or(time, |t| t.max(time))),
            }
            return Some(Ok(used));
        }
    }
    // `mehr als eine Woche alt`, `less than a day old`, `over a year old`.
    let measured = match () {
        _ if word(0, &["mehr", "more"]) && word(1, THAN) => Some((2, true)),
        _ if word(0, &["weniger", "less"]) && word(1, THAN) => Some((2, false)),
        _ if word(0, &["ueber", "over"]) => Some((1, true)),
        _ => None,
    };
    if let Some((from, older)) = measured
        && let Some((time, length)) = moment(&tokens[from..], clock, !older)
        && word(from + length, &["alt", "alte", "alten", "old"])
    {
        let used = from + length + 1;
        match older {
            true => filter.older = Some(time),
            false => filter.newer = Some(time),
        }
        return Some(Ok(used + usize::from(word(used, BE))));
    }
    // `seit zwei Wochen nicht geändert`
    if word(0, &["seit", "since"]) {
        let (time, length) = moment(&tokens[1..], clock, false)?;
        let mut at = 1 + length;
        if !word(at, &["nicht", "not"]) {
            return None;
        }
        at += 1 + usize::from(word(at + 1, &["mehr"]));
        if !word(at, CHANGED) {
            return Some(Err(None));
        }
        at += 1;
        while word(at, &["wurden", "wurde", "worden", "habe", "haben"]) {
            at += 1;
        }
        filter.older = Some(time);
        return Some(Ok(at));
    }
    if let Some(found) = negation(text, tokens, filter, scope) {
        return Some(found);
    }
    // `untagged`, `mit keinem Schlagwort`, `without a tag`.
    if word(0, UNTAGGED) {
        filter.untagged = true;
        return Some(Ok(1));
    }
    let lacking = match () {
        _ if word(0, &["ohne", "without"]) => Some(1),
        _ if word(0, &["mit", "with"]) && word(1, &["keinem", "keinen", "no"]) => Some(2),
        _ if word(0, &["kein", "keine", "keinen", "no"]) => Some(1),
        _ => None,
    };
    if let Some(mut at) = lacking {
        while word(at, ARTICLES)
            || word(
                at,
                &["jedes", "jede", "jeden", "any", "irgendein", "a", "an"],
            )
        {
            at += 1;
        }
        if word(at, TAG_WORDS) {
            at += 1;
            // `ohne Schlagwort wichtig`
            match used_tag(text, tokens.get(at), scope) {
                Some(name) => {
                    filter.without_tags.push(name);
                    at += 1;
                }
                None => filter.untagged = true,
            }
            return Some(Ok(at + usize::from(word(at, &["haben", "hat"]))));
        }
        if word(at, COLLECTION_WORDS) {
            filter.loose = true;
            return Some(Ok(at + 1));
        }
    }
    exclusion(text, tokens, filter, scope)
}

/// A tag that is said: one that is in use, or quoted.
fn used_tag(text: &str, name: Option<&Token>, scope: &Scope<'_>) -> Option<String> {
    let name = name?;
    let tag = key(&raw(text, core::slice::from_ref(name)));
    let entries = scope.index.entries();
    let used = name.kind == Kind::Quoted || entries.iter().any(|e| e.tags.contains(&tag));
    used.then_some(tag)
}

/// `nicht in Archiv`, `not from today`, `in keiner Sammlung`.
fn negation(
    text: &str,
    tokens: &[Token],
    filter: &mut Filter,
    scope: &Scope<'_>,
) -> Option<Result<usize, Option<String>>> {
    let word = |at: usize, words: &[&str]| is(tokens, at, words);
    if word(0, IN) && word(1, &["keiner", "keinem", "no"]) && word(2, COLLECTION_WORDS) {
        filter.loose = true;
        return Some(Ok(3 + usize::from(word(3, BE))));
    }
    // `nicht aber die von gestern` is an exception.
    if word(1, &["aber"]) {
        return None;
    }
    let not = [
        "nicht", "not", "aren't", "isn't", "haven't", "hasn't", "wasn't", "weren't",
    ];
    if !word(0, &not) {
        return None;
    }
    let mut at = 1;
    while word(at, &["mehr", "been", "yet", "noch"]) {
        at += 1;
    }
    // `not tagged`, `not tagged wichtig`.
    if word(at, &["getaggt", "getaggte", "verschlagwortet", "tagged"]) {
        return Some(Ok(match used_tag(text, tokens.get(at + 1), scope) {
            Some(tag) => {
                filter.without_tags.push(tag);
                at + 2
            }
            None => {
                filter.untagged = true;
                at + 1
            }
        }));
    }
    // `nicht geändert seit Montag`, `not changed for a week`.
    if word(at, CHANGED) || word(at, &["touched", "angefasst"]) {
        if !word(at + 1, &["seit", "since", "for", "in"]) {
            return Some(Err(None));
        }
        let mut from = at + 2;
        while word(from, &["the", "den", "der", "last", "letzten"]) {
            from += 1;
        }
        let Some((time, length)) = moment(&tokens[from..], &scope.clock, false) else {
            return Some(Err(None));
        };
        filter.older = Some(time);
        return Some(Ok(from + length));
    }
    let rest = &tokens[at..];
    if is(rest, 0, IN) && is(rest, 1, &["einer", "a", "any"]) && is(rest, 2, COLLECTION_WORDS) {
        filter.loose = true;
        return Some(Ok(at + 3));
    }
    // What follows says what is left out: a place, a time, an age.
    let mut inner = Filter::default();
    if is(rest, 0, IN) || is(rest, 0, OLDER) || is(rest, 0, NEWER) {
        return Some(match relative_qualifiers(text, rest, &mut inner, scope) {
            Ok(()) if !inner.is_empty() => {
                filter.without.push(Without::Filter(Box::new(inner)));
                Ok(tokens.len())
            }
            // `nicht in Archiv und älter als …`: only the first is negated.
            _ => first_part(text, rest, scope).map(|(inner, length)| {
                filter.without.push(Without::Filter(Box::new(inner)));
                at + length
            }),
        });
    }
    if let Some((range, length)) = parse(rest, &scope.clock) {
        inner.range = Some(range);
        filter.without.push(Without::Filter(Box::new(inner)));
        return Some(Ok(at + length));
    }
    // `but not Einkauf` is read by `exclusion`.
    Some(Err(None))
}

/// The longest beginning that is a condition of its own, before `und`.
fn first_part(
    text: &str,
    tokens: &[Token],
    scope: &Scope<'_>,
) -> Result<(Filter, usize), Option<String>> {
    let mut missing = None;
    for end in (1..tokens.len()).rev() {
        if !is(tokens, end, AND) && !is(tokens, end - 1, BE) {
            continue;
        }
        let mut inner = Filter::default();
        match relative_qualifiers(text, &tokens[..end], &mut inner, scope) {
            Ok(()) if !inner.is_empty() => return Ok((inner, end)),
            Ok(()) => {}
            Err(name) => missing = name,
        }
    }
    let mut inner = Filter::default();
    relative_qualifiers(text, tokens, &mut inner, scope)?;
    if missing.is_some() || inner.is_empty() {
        return Err(missing);
    }
    Ok((inner, tokens.len()))
}

/// The word that stands for the case of what `außer` takes away.
const DATIVE: &[&str] = &["dem", "den"];

/// Whether `und X` is one more exception after those in `filter`, and not a
/// set of its own that is meant in addition: a name, or a plain kind that is
/// said like the exceptions before it (without an article, in the dative after
/// `außer`, or with the article of one of them), or a number after a number.
fn one_more(tokens: &[Token], at: usize, without: &Without, said: &[Said], dative: bool) -> bool {
    let Without::Filter(inner) = without else {
        return true;
    };
    if inner.count.is_some() {
        return said.iter().any(|said| said.counted);
    }
    let article = tokens.get(at).filter(|token| token.is_any(ARTICLES));
    let like_before = match article {
        None => true,
        Some(article) => {
            dative && article.is_any(DATIVE)
                || said
                    .iter()
                    .any(|said| said.plain && said.article == Some(article.norm.as_str()))
        }
    };
    let new_kind = said.iter().all(|said| said.kind != inner.kind);
    plain(inner) && like_before && new_kind
}

/// Nothing but a kind.
fn plain(filter: &Filter) -> bool {
    let kind_only = Filter {
        kind: filter.kind,
        all: filter.all,
        one: filter.one,
        ..Filter::default()
    };
    filter.kind.is_some() && *filter == kind_only
}

/// How an exception was said.
struct Said<'t> {
    article: Option<&'t str>,
    kind: Option<&'static str>,
    plain: bool,
    counted: bool,
}

/// `außer …`: what stands behind it, to the end.
fn exclusion(
    text: &str,
    tokens: &[Token],
    filter: &mut Filter,
    scope: &Scope<'_>,
) -> Option<Result<usize, Option<String>>> {
    let word = |at: usize, words: &[&str]| is(tokens, at, words);
    let mut at = match () {
        _ if word(0, &["ausser", "ausgenommen", "except", "excluding"]) => 1,
        _ if word(0, &["bis"]) && word(1, &["auf"]) => 2,
        _ if word(0, &["apart", "aside"]) && word(1, &["from"]) => 2,
        _ if word(0, &["other"]) && word(1, &["than"]) => 2,
        _ if word(0, &["mit"]) && word(1, &["ausnahme"]) => 2,
        _ if word(0, &["with"]) && word(2, &["exception"]) => 3,
        _ if word(0, &["but"]) => 1,
        _ if word(0, &["aber"]) && word(1, &["nicht", "ohne"]) => 2,
        _ if word(0, &["nicht", "not"]) && word(1, &["aber"]) => 2,
        _ if word(0, &["nicht", "not"]) => 1,
        // `ohne die Bilder`, but `ohne Einkauf` may be about the content.
        _ if word(0, &["ohne", "without"])
            && word(1, ARTICLES)
            && tokens
                .get(2)
                .and_then(kind_word)
                .is_some_and(|(_, many)| many) =>
        {
            1
        }
        _ => return None,
    };
    while word(at, &["for", "von", "of", "not", "nicht"]) {
        at += 1;
    }
    let dative = word(0, &["ausser", "ausgenommen"]);
    let mut said: Vec<Said<'_>> = Vec::new();
    let mut named = false;
    // The kind each exception calls its objects, and whether it says more
    // than that.
    let mut nouns = Vec::new();
    while at < tokens.len() {
        // The longest item that ends where the list goes on.
        let found = (at + 1..=tokens.len())
            .rev()
            .filter(|&end| end == tokens.len() || is(tokens, end, AND))
            .find_map(|end| Some((end, item(text, &tokens[at..end], filter, scope)?)));
        let Some((end, without)) = found else {
            return Some(Err(None));
        };
        // `außer Einkauf und Ideen, die alt sind`: which are?
        if named && is(tokens, at, RELATIVE) && !is(tokens, at + 1, ARTICLES) {
            let noun = tokens.get(at + 1).and_then(kind_word).is_some();
            if !noun {
                return Some(Err(None));
            }
        }
        if !said.is_empty() && !one_more(tokens, at, &without, &said, dative) {
            return Some(Err(None));
        }
        let article = tokens.get(at).filter(|token| token.is_any(ARTICLES));
        said.push(match &without {
            Without::Filter(inner) => Said {
                article: article.map(|token| token.norm.as_str()),
                kind: inner.kind,
                plain: plain(inner),
                counted: inner.count.is_some(),
            },
            Without::Objects(_) => Said {
                article: None,
                kind: None,
                plain: false,
                counted: false,
            },
        });
        named = matches!(without, Without::Objects(_));
        nouns.push(match &without {
            Without::Filter(inner) => (inner.kind, !inner.is_empty()),
            Without::Objects(_) => (head_noun(&tokens[at..end]), true),
        });
        filter.without.push(without);
        at = end;
        while is(tokens, at, AND) || is(tokens, at, &["auch", "also"]) {
            at += 1;
        }
    }
    // `alle bis auf die neueste Notiz` is about notes: without this it would
    // take everything else, too. Exceptions of different kinds say not which.
    if filter.bare
        && filter.kind.is_none()
        && let Some(&(kind, _)) = nouns
            .iter()
            .find(|(kind, narrows)| kind.is_some() && *narrows)
    {
        if nouns
            .iter()
            .any(|(other, _)| other.is_some() && *other != kind)
        {
            return Some(Err(None));
        }
        filter.kind = kind;
    }
    filter.listed = true;
    match filter.without.is_empty() {
        true => Some(Err(None)),
        false => Some(Ok(tokens.len())),
    }
}

/// One thing that is left out of `base`.
fn item(text: &str, tokens: &[Token], base: &Filter, scope: &Scope<'_>) -> Option<Without> {
    let mut at = 0;
    while is(tokens, at, ARTICLES) && !is(tokens, at, THOSE) {
        at += 1;
    }
    let article = at > 0;
    let rest = &tokens[at..];
    if rest.is_empty() {
        return None;
    }
    // `denen in Archiv`, `the ones from today`, `die von heute`.
    let those = is(rest, 0, THOSE);
    let qualified = article
        && (is(rest, 0, IN)
            || is(rest, 0, &["von", "vom", "ohne", "mit", "with", "without"])
            || is(rest, 0, OLDER)
            || is(rest, 0, NEWER)
            || parse(rest, &scope.clock).is_some());
    if those || qualified {
        let mut inner = base.of_those();
        let rest = &rest[usize::from(those)..];
        let before = inner.clone();
        relative_qualifiers(text, rest, &mut inner, scope).ok()?;
        return (inner != before).then(|| Without::Filter(Box::new(inner)));
    }
    if let Ok(mut inner) = describe_item(text, tokens, scope) {
        let noun = tokens.iter().any(|token| kind_word(token).is_some());
        if !noun {
            inner.count?;
            // `außer den letzten drei`: of those that are meant.
            let mut own = base.of_those();
            own.count = inner.count;
            own.range = inner.range.or(own.range);
            inner = own;
        }
        return Some(Without::Filter(Box::new(inner)));
    }
    named(text, rest, scope).map(Without::Objects)
}

/// The kind of `die Notiz Einkauf`.
fn head_noun(tokens: &[Token]) -> Option<&'static str> {
    let at = tokens.iter().position(|token| !token.is_any(ARTICLES))?;
    let (pattern, _) = kind_word(&tokens[at])?;
    Some(pattern).filter(|pattern| *pattern != "*" && tokens.len() > at + 1)
}

/// Objects with this name; a collection with what is in it.
fn named(text: &str, tokens: &[Token], scope: &Scope<'_>) -> Option<Vec<ObjectId>> {
    let mut name = tokens;
    let mut kind = None;
    if let [first, more @ ..] = name
        && let Some((pattern, _)) = kind_word(first)
        && !more.is_empty()
    {
        kind = Some(pattern);
        name = more;
    }
    let wanted = |entry: &Entry| {
        !entry.is_internal()
            && kind.is_none_or(|kind| synordel_action_kit::kind_matches(kind, &entry.kind))
    };
    let found = scope.index.find(&raw(text, name), wanted);
    let best = found.first().filter(|best| best.score >= SAME)?.score;
    let mut out = Vec::new();
    for found in found.iter().take_while(|found| found.score == best) {
        let entry = &scope.index.entries()[found.entry];
        out.push(entry.id);
        if entry.is_collection() {
            let members = scope.index.entries().iter().map(|entry| entry.id);
            out.extend(members.filter(|id| scope.index.contains(entry.id, *id)));
        }
    }
    Some(out)
}
