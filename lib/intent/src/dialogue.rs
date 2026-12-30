//! What goes on between goals: a question about an unclear one, and goals that
//! follow up on the last result. Pure; whoever keeps the state brings the
//! time.
//!
//! See `README.md`, "Dialogue".

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_action_kit::{kind_matches, quote};
use synordel_contracts::actions::Effect;
use synordel_contracts::common::{ObjectId, Value, ValueType};
use synordel_contracts::intent::intent::Step;

use crate::advice::{icon, kind_name};
use crate::index::{COLLECTION, Entry, Index};
use crate::moments::{self, Clock};
use crate::reference::{ARTICLES, Missing, kind_word};
use crate::rules::{MAX_STEPS, describe_steps, strongest};
use crate::sets::{NEWER, OLDER, TAG_WORDS, THAN, UNTAGGED};
use crate::words::{Kind, Token, key, no_name, tokens};
use crate::{Goal, Interpreter, Knowledge, Misunderstanding, Proposal, Texts, World, step_of};

/// How long the last result can be referred to.
pub const REMEMBERED: i64 = 600_000_000_000;
/// Candidates of one question.
const CHOICES: usize = 4;
/// A plan that rests on an earlier result is shown before it changes anything.
const SHOWN: u32 = 89;
/// Stands in a goal for an object chosen as the answer to a question.
pub const BOUND: &str = "§";

/// What a goal is read with besides its words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Given {
    /// The object [`BOUND`] means.
    pub bound: Option<ObjectId>,
    /// A value that was asked for: action, parameter and value.
    pub argument: Option<(String, String, Value)>,
    /// What `sie` and `them` mean, and a goal that only says what to do.
    pub last: Vec<ObjectId>,
}

/// What a goal has done, as far as a later one can refer to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    /// What it was about, in the order shown.
    pub objects: Vec<ObjectId>,
    pub steps: Vec<Step>,
    /// Takes it back; 0 if nothing can.
    pub undo: u64,
}

/// The last result and whether it still counts.
#[derive(Clone, Debug, Default)]
pub struct Memory {
    done: Option<(Done, i64)>,
    moved: bool,
}

/// Why nothing can be referred to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stale {
    Nothing,
    /// The user went to another context.
    Moved,
    Old,
}

impl Memory {
    pub fn remember(&mut self, done: Done, now: i64) {
        self.done = Some((done, now));
        self.moved = false;
    }

    /// The user looks at something else now.
    pub fn move_on(&mut self) {
        self.moved = true;
    }

    /// After it was taken back.
    pub fn forget(&mut self) {
        self.done = None;
    }

    pub fn last(&self, now: i64) -> Result<&Done, Stale> {
        match &self.done {
            None => Err(Stale::Nothing),
            Some(_) if self.moved => Err(Stale::Moved),
            Some((_, at)) if now.saturating_sub(*at) >= REMEMBERED => Err(Stale::Old),
            Some((done, _)) => Ok(done),
        }
    }
}

/// What the objects of a plan are that a later goal can mean: what it found,
/// changed or made, never where it put it. A new collection that took objects
/// is where they were put. `results` are the values of the steps.
pub fn subjects(steps: &[Step], results: &[Value], catalogue: &crate::Catalogue) -> Vec<ObjectId> {
    let found = |value: &Value, out: &mut Vec<ObjectId>| crate::rules::objects_in(value, out);
    let mut out = Vec::new();
    let mut made = Vec::new();
    let mut destinations = BTreeSet::new();
    for (number, (step, result)) in steps.iter().zip(results).enumerate() {
        if step.effect == Effect::Observe {
            if matches!(result, Value::List(_) | Value::Object(_)) {
                found(result, &mut out);
            }
            continue;
        }
        if let Value::Object(id) = result {
            made.push((number, *id));
            continue;
        }
        let Some(action) = catalogue.find(&step.action) else {
            continue;
        };
        let mut objects = action
            .parameters
            .iter()
            .filter(|parameter| parameter.r#type == ValueType::Object)
            .filter_map(|parameter| step.arguments.iter().find(|a| a.name == parameter.name));
        if let Some(argument) = objects.next() {
            let mut ids = Vec::new();
            found(&argument.value, &mut ids);
            // What an earlier step makes is that step's result.
            out.extend(ids.into_iter().filter_map(|id| match step_of(id) {
                Some(step) => match results.get(usize::from(step) - 1) {
                    Some(Value::Object(id)) => Some(*id),
                    _ => None,
                },
                None => Some(id),
            }));
        }
        for argument in objects {
            if let Value::Object(id) = argument.value {
                destinations.extend(step_of(id).map(|step| usize::from(step) - 1));
            }
        }
    }
    let changed = !out.is_empty();
    out.extend(
        made.into_iter()
            .filter(|(number, _)| !(changed && destinations.contains(number)))
            .map(|made| made.1),
    );
    if out.is_empty() {
        for step in steps {
            // A search that found nothing is about nothing.
            if step.action == FIND {
                continue;
            }
            let Some(action) = catalogue.find(&step.action) else {
                continue;
            };
            let first = action.parameters.iter().find(|parameter| {
                parameter.r#type == ValueType::Object
                    && step.arguments.iter().any(|a| a.name == parameter.name)
            });
            let argument = first
                .and_then(|parameter| step.arguments.iter().find(|a| a.name == parameter.name));
            if let Some(argument) = argument {
                found(&argument.value, &mut out);
            }
        }
    }
    let mut seen = BTreeSet::new();
    out.retain(|id| step_of(*id).is_none() && seen.insert(*id));
    out
}

// ---- follow-ups ------------------------------------------------------------

/// How a goal refers to what was before.
#[derive(Clone, Debug, PartialEq)]
pub enum Follow {
    /// `doch nicht`.
    TakeBack,
    /// `nur die ersten zwei`.
    Narrow(Part, usize),
    /// Goals to try in this order, all about the last result.
    Continue(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    First,
    Last,
    Newest,
    Oldest,
    Largest,
    Smallest,
}

const TAKE_BACK: &[&str] = &[
    "doch nicht",
    "nein doch nicht",
    "ne doch nicht",
    "nee doch nicht",
    "ach nein",
    "ach doch nicht",
    "das doch nicht",
    "doch lieber nicht",
    "lieber doch nicht",
    "lieber nicht",
    "mach das doch nicht",
    "doch nicht machen",
    "lass das",
    "lass es",
    "never mind",
    "nevermind",
    "actually no",
    "actually never mind",
    "no never mind",
    "scratch that",
    "forget it",
    "on second thought no",
    "dont do that",
    "vergiss das",
    "vergiss es",
    "vergiss das schon",
    "nimm das zurueck",
    "never mind i changed my mind",
    "i changed my mind",
    "ich habs mir anders ueberlegt",
];

/// Words in front of a follow-up.
const AFTER: &[&str] = &[
    "und", "and", "dann", "then", "jetzt", "now", "auch", "also", "bitte", "please", "noch", "ok",
    "okay", "gut", "danach", "nun",
];

const PLURAL: &[&str] = &["sie", "them", "those", "these", "beide", "both", "davon"];

fn words(tokens: &[Token]) -> Vec<&Token> {
    tokens
        .iter()
        .filter(|token| token.kind != Kind::Mark)
        .collect()
}

fn said(words: &[&Token]) -> String {
    let all: Vec<&str> = words.iter().map(|token| token.norm.as_str()).collect();
    all.join(" ").replace('\'', "")
}

fn number(word: &str) -> Option<usize> {
    const WORDS: [(&str, usize); 18] = [
        ("eins", 1),
        ("eine", 1),
        ("one", 1),
        ("zwei", 2),
        ("two", 2),
        ("drei", 3),
        ("three", 3),
        ("vier", 4),
        ("four", 4),
        ("fuenf", 5),
        ("five", 5),
        ("sechs", 6),
        ("six", 6),
        ("sieben", 7),
        ("seven", 7),
        ("acht", 8),
        ("eight", 8),
        ("zehn", 10),
    ];
    word.parse()
        .ok()
        .filter(|n| *n > 0)
        .or_else(|| WORDS.iter().find(|w| w.0 == word).map(|w| w.1))
}

fn part(word: &str) -> Option<Part> {
    let stem = word
        .strip_suffix("en")
        .or_else(|| word.strip_suffix('e'))
        .unwrap_or(word);
    Some(match stem {
        "erst" | "first" => Part::First,
        "letzt" | "last" => Part::Last,
        "neuest" | "newest" | "latest" => Part::Newest,
        "aeltest" | "oldest" => Part::Oldest,
        "groesst" | "largest" | "biggest" => Part::Largest,
        "kleinst" | "smallest" => Part::Smallest,
        _ => return None,
    })
}

/// `nur die ersten zwei`, `only the last one`.
fn narrow(words: &[&Token]) -> Option<(Part, usize)> {
    let mut rest = words;
    let mut only = false;
    while let [first, more @ ..] = rest {
        if first.is_any(&["nur", "bloss", "only", "just"]) {
            only = true;
        } else if !first.is_any(AFTER) && !first.is_any(&["doch", "aber", "but"]) {
            break;
        }
        rest = more;
    }
    if !only {
        return None;
    }
    while let [first, more @ ..] = rest
        && first.is_any(&["die", "der", "das", "den", "the"])
    {
        rest = more;
    }
    let (first, mut rest) = rest.split_first()?;
    let (part, mut count) = match part(&first.norm) {
        Some(part) => (part, None),
        // `die zwei ersten`
        None => {
            let n = number(&first.norm)?;
            let (next, more) = rest.split_first()?;
            rest = more;
            (self::part(&next.norm)?, Some(n))
        }
    };
    if count.is_none()
        && let Some((next, more)) = rest.split_first()
        && let Some(n) = number(&next.norm)
    {
        count = Some(n);
        rest = more;
    }
    while let [more @ .., last] = rest
        && last.is_any(&["bitte", "please"])
    {
        rest = more;
    }
    // At most a noun: `only the first two notes`.
    match rest {
        [] => Some((part, count.unwrap_or(1))),
        [noun] if kind_word(noun).is_some() || noun.is_any(&["davon", "one", "ones"]) => {
            Some((part, count.unwrap_or(1)))
        }
        _ => None,
    }
}

/// Whether the goal continues the one before, and how.
pub fn follow(text: &str) -> Option<Follow> {
    let (all, complete) = tokens(text);
    let words = words(&all);
    if !complete || words.is_empty() || words.len() > 16 {
        return None;
    }
    if TAKE_BACK.contains(&said(&words).as_str()) {
        return Some(Follow::TakeBack);
    }
    if let Some((part, count)) = narrow(&words) {
        return Some(Follow::Narrow(part, count));
    }
    let mut at = 0;
    let mut marked = false;
    while at + 1 < words.len() && words[at].is_any(AFTER) {
        marked |= words[at].is_any(&["und", "and", "dann", "then", "jetzt", "now", "danach"]);
        at += 1;
    }
    let first = words[at];
    let rest = text[first.start..].trim().trim_end_matches(['.', '!']);
    let english = first.is_any(&["into", "to", "onto"])
        || words
            .iter()
            .any(|w| w.is_any(&["and", "now", "the", "them", "collection", "also"]));
    let place = first.is_any(&[
        "in", "ins", "nach", "zu", "zur", "zum", "into", "to", "onto",
    ]);
    let pronoun = words.iter().enumerate().any(|(index, word)| {
        word.is_any(PLURAL)
                // `diese Notiz` says which; `diese` alone does not.
                || word.is_any(&["diese", "these", "those"])
                    && words.get(index + 1).is_none_or(|next| kind_word(next).is_none())
    });
    if !(marked || place || pronoun) {
        return None;
    }
    let mut goals = Vec::new();
    if place {
        let moves = first.is_any(&["nach", "to"]);
        goals.push(match (english, moves) {
            (false, false) => alloc::format!("lege sie {rest}"),
            (false, true) => alloc::format!("verschiebe sie {rest}"),
            (true, false) => alloc::format!("put them {rest}"),
            (true, true) => alloc::format!("move them {rest}"),
        });
    } else if pronoun {
        goals.push(rest.into());
    } else {
        // `und löschen`, `and open`: what it is about is left out.
        goals.push(rest.into());
        match english {
            false => {
                goals.push(alloc::format!("{rest} sie"));
                goals.push(alloc::format!("sie {rest}"));
            }
            true => goals.push(alloc::format!("{rest} them")),
        }
    }
    Some(Follow::Continue(goals))
}

// ---- positions -------------------------------------------------------------

/// `die erste`, `the last two`, `alle außer der ersten`, `them all`: which of
/// the last result a goal is about.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    part: Part,
    /// Objects of that order before the first one meant.
    skip: usize,
    count: usize,
    /// All but these.
    but: bool,
    kind: Option<&'static str>,
    /// Bytes of the goal that say it.
    start: usize,
    end: usize,
    english: bool,
}

const ARTICLE: &[&str] = &["die", "der", "das", "den", "dem", "the"];
const ONLY: &[&str] = &["nur", "bloss", "only", "just"];
const EVERY: &[&str] = &["alle", "alles", "all", "everything"];
const EXCEPT: &[&str] = &["ausser", "except", "but"];
/// What can follow a position without saying which objects are meant.
const DOING: &[&str] = &[
    "loeschen",
    "entfernen",
    "wegwerfen",
    "verwerfen",
    "oeffnen",
    "zeigen",
    "anzeigen",
    "duplizieren",
    "kopieren",
    "weg",
    "bitte",
    "please",
    "too",
    "auch",
];
/// What can stand for an article in front of a position.
const OWNED: &[&str] = &[
    "mein", "meine", "meinen", "meines", "diese", "diesen", "dieses", "my", "this", "that",
    "these", "those",
];
/// Words for a place in a list that [`ranked`] does not count.
const SOMEWHERE: &[&str] = &[
    "obere",
    "oberen",
    "oberste",
    "obersten",
    "untere",
    "unteren",
    "unterste",
    "untersten",
    "vorige",
    "vorigen",
    "naechste",
    "naechsten",
    "andere",
    "anderen",
    "uebrige",
    "uebrigen",
    "restliche",
    "restlichen",
    "nummer",
];
/// Units of time: `die letzte Woche` is no position.
const TIMES: &[&str] = &[
    "stunde", "stunden", "tag", "tage", "tagen", "woche", "wochen", "monat", "monate", "monaten",
    "jahr", "jahre", "jahren", "hour", "hours", "day", "days", "week", "weeks", "month", "months",
    "year", "years",
];
/// What a position can count inside one object or in what was done:
/// `die letzte Version`, `die erste Aufgabe`.
const WITHIN: &[&str] = &[
    "version",
    "fassung",
    "zeile",
    "aufgabe",
    "punkt",
    "aktion",
    "aenderung",
    "schritt",
    "line",
    "task",
    "action",
    "change",
    "step",
];
/// What a position can be followed by to say where to or how.
const TOWARDS: &[&str] = &[
    "in", "ins", "nach", "zu", "zur", "zum", "into", "to", "onto", "mit", "with", "als", "as",
];

/// Words that build a sentence. In the name of an object they describe
/// nothing: `für immer` does not mean `Idee für den Balkon`.
const FUNCTION: &[&str] = &[
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "eines",
    "the", "a", "an", "fuer", "im", "in", "ins", "am", "an", "ans", "auf", "aus", "bei", "beim",
    "bis", "durch", "gegen", "mit", "nach", "neben", "ob", "ohne", "seit", "ueber", "um", "unter",
    "von", "vom", "vor", "zu", "zum", "zur", "zwischen", "for", "on", "at", "by", "of", "with",
    "to", "from", "over", "under", "und", "oder", "aber", "als", "wie", "and", "or", "but", "as",
    "ich", "du", "er", "es", "wir", "ihr", "sie", "mein", "dein", "sein", "nicht", "nie", "kein",
    "noch", "nur", "schon", "immer", "ewig", "so", "sehr", "ganz", "mehr", "wieder", "kann",
    "soll", "muss", "darf", "ist", "sind", "i", "you", "it", "is", "are", "not", "no", "can",
    "may", "must",
];
/// What says that the collection or time after it is where the objects meant
/// are from.
const SINCE: &[&str] = &["aus", "von", "vom", "from", "seit", "since"];
/// After `in` they make it say where to: `in die Sammlung Archiv`.
const TO: &[&str] = &["die", "das", "den", "eine", "ein"];

/// Position in a list by its number, `zweite`.
fn nth(word: &str) -> Option<usize> {
    let stem = ["en", "er", "es", "e"]
        .iter()
        .find_map(|end| word.strip_suffix(end))
        .unwrap_or(word);
    Some(match stem {
        "zweit" | "second" => 1,
        "dritt" | "third" => 2,
        "viert" | "fourth" => 3,
        "fuenft" | "fifth" => 4,
        _ => return None,
    })
}

fn ranked(word: &str) -> Option<(Part, usize)> {
    part(word)
        .map(|part| (part, 0))
        .or_else(|| nth(word).map(|skip| (Part::First, skip)))
}

/// The position said from `words[at]` on.
fn place_at(words: &[&Token], at: usize) -> Option<Place> {
    let is = |i: usize, list: &[&str]| words.get(i).is_some_and(|w| w.is_any(list));
    let kind = |i: usize| words.get(i).and_then(|w| kind_word(w)).map(|k| k.0);
    let mut place = Place {
        part: Part::First,
        skip: 0,
        count: 0,
        but: false,
        kind: None,
        start: words[at].start,
        end: 0,
        english: false,
    };
    let done = |mut place: Place, end: usize| {
        place.end = words[end - 1].end;
        place.english = words[at..end]
            .iter()
            .any(|w| w.is_any(&["the", "all", "them", "only", "just", "everything"]));
        Some(place)
    };
    // `them all`, `sie alle`, `all of them`
    if is(at, PLURAL) && is(at + 1, EVERY) {
        place.count = usize::MAX;
        return done(place, at + 2);
    }
    if is(at, EVERY) && is(at + 1, &["of"]) && is(at + 2, PLURAL) {
        place.count = usize::MAX;
        return done(place, at + 3);
    }
    let mut i = at;
    while is(i, ONLY) {
        i += 1;
    }
    let every = is(i, EVERY);
    if every {
        i += 1;
        if let Some(pattern) = kind(i) {
            place.kind = Some(pattern);
            i += 1;
        }
    }
    if every && is(i, EXCEPT) {
        place.but = true;
        i += 1;
    } else if every && is(i, &["bis"]) && is(i + 1, &["auf"]) {
        place.but = true;
        i += 2;
    } else if every {
        return None;
    }
    let article = words.get(i).filter(|w| w.is_any(ARTICLE));
    i += usize::from(article.is_some());
    // `die alle`
    if article.is_some() && !every && is(i, EVERY) && kind(i + 1).is_none() {
        place.count = usize::MAX;
        return done(place, i + 1);
    }
    // `die zwei ersten`
    let mut count = words.get(i).and_then(|w| number(&w.norm));
    i += usize::from(count.is_some());
    let word = words.get(i)?;
    (place.part, place.skip) = ranked(&word.norm)?;
    i += 1;
    if count.is_none()
        && let Some(n) = words.get(i).and_then(|w| number(&w.norm))
    {
        count = Some(n);
        i += 1;
    }
    if let Some(pattern) = kind(i) {
        place.kind = Some(pattern);
        i += 1;
    } else if is(i, &["davon", "one", "ones"]) {
        i += 1;
    }
    // `die ersten` does not say how many.
    let many = article.is_some_and(|a| a.is("die")) && word.norm.ends_with("en")
        || words[i - 1].is("ones");
    if count.is_none() && many {
        return None;
    }
    place.count = count.unwrap_or(1);
    done(place, i)
}

/// `alle Notizen mit Ausnahme der letzten drei`: the noun stands before the
/// exception.
fn excepted(words: &[&Token], at: usize) -> bool {
    let before = &words[..at];
    before
        .iter()
        .position(|w| kind_word(w).is_some())
        .is_some_and(|noun| {
            before[noun..]
                .iter()
                .any(|w| w.is_any(EXCEPT) || w.is_any(&["ausnahme", "auf"]))
        })
}

/// The one position a goal speaks of, if nothing else says which objects.
fn position(text: &str) -> Option<Place> {
    let (all, complete) = tokens(text);
    let words = words(&all);
    if !complete {
        return None;
    }
    let (at, place) = (0..words.len()).find_map(|at| Some((at, place_at(&words, at)?)))?;
    if place.kind.is_none() && excepted(&words, at) {
        return None;
    }
    let filler = |w: &Token| w.is_any(crate::words::FILLERS) || w.is_any(AFTER);
    let tail: Vec<&&Token> = words
        .iter()
        .filter(|w| w.start >= place.end)
        .skip_while(|w| filler(w))
        .collect();
    let fits = match tail.first() {
        None => true,
        // `die erste Notiz in Reisen` is a description of its own.
        Some(first) if first.is_any(TOWARDS) => {
            place.kind.is_none()
                || !first.is("in")
                || tail.get(1).is_some_and(|next| next.is_any(TO))
        }
        Some(_) => tail.iter().all(|w| w.is_any(DOING) || filler(w)),
    };
    fits.then_some(place)
}

/// Whether a word is one of those in the name of an object, but for its ending.
fn in_a_name(word: &str, index: &Index) -> bool {
    let ending = |long: &str, short: &str| {
        long.strip_prefix(short)
            .is_some_and(|end| ["", "e", "n", "s", "en", "er"].contains(&end))
    };
    index
        .entries()
        .iter()
        .filter(|entry| !entry.is_internal() && !entry.recovery)
        .flat_map(|entry| entry.key().split(' '))
        .any(|own| ending(own, word) || ending(word, own))
}

/// What a goal that speaks of a position says of which objects.
#[derive(Debug, PartialEq)]
enum Said {
    /// Nothing: whatever follows, known or not, does not say it.
    Bare,
    /// A noun, a time, a part or a collection.
    Described,
    /// Words of the names of objects; the plain reading has to mean one.
    Named(Vec<String>),
}

/// What is said beside the position of a goal, `None` without one. A noun of
/// a kind that the last result holds (`listed`) points into that result and
/// describes nothing by itself.
fn said_of(
    text: &str,
    index: &Index,
    clock: &Clock,
    listed: impl Fn(&str) -> bool,
) -> Option<Said> {
    let (all, _) = tokens(text);
    let words = words(&all);
    let is = |at: usize, list: &[&str]| words.get(at).is_some_and(|w| w.is_any(list));
    let numbered = |at: usize| words.get(at).is_some_and(|w| number(&w.norm).is_some());
    let kind = |at: usize| words.get(at).and_then(|w| kind_word(w)).map(|k| k.0);
    let part = |at: usize| is(at, TIMES) || is(at, WITHIN);
    let noun = |at: usize| part(at) || kind(at).is_some_and(|kind| !listed(kind));
    let named = |at: usize| {
        words.get(at).filter(|w| {
            let said = [
                DOING,
                TOWARDS,
                AFTER,
                BESIDE,
                FUNCTION,
                crate::words::FILLERS,
            ];
            !said.iter().any(|list| w.is_any(list)) && in_a_name(&w.norm, index)
        })
    };
    let collection = |at: usize| {
        words.get(at).is_some_and(|w| {
            index
                .entries()
                .iter()
                .any(|entry| entry.is_collection() && !entry.recovery && entry.key() == w.norm)
        })
    };
    // `aus Arbeit`, `von gestern`, `in der Sammlung Reisen`, `in Reisen`
    let from = |at: usize| {
        let mut what = at + 1;
        what += usize::from(is(what, &["der", "dem", "the"]));
        what += usize::from(is(what, &["sammlung", "collection"]));
        if is(at, SINCE) {
            collection(what)
                || words.get(what..).is_some_and(|rest| {
                    let rest: Vec<Token> = rest.iter().map(|w| (*w).clone()).collect();
                    moments::parse(&rest, clock).is_some()
                })
        } else {
            is(at, &["in"]) && !is(at + 1, TO) && collection(what)
        }
    };
    // `ohne Schlagwort`, `mit dem Schlagwort X`, `älter als eine Woche`
    let condition = |at: usize| {
        let what = at + 1 + usize::from(is(at + 1, ARTICLES));
        is(at, UNTAGGED)
            || is(at, &["ohne", "without", "mit", "with"]) && is(what, TAG_WORDS)
            || (is(at, OLDER) || is(at, NEWER)) && is(at + 1, THAN)
    };
    let mut names = Vec::new();
    let mut said = None;
    for at in 0..words.len() {
        let determined = is(at, ARTICLE) || is(at, OWNED) || is(at, EXCEPT);
        // `die zwei ersten`, `die ersten zwei`
        let mut next = at + usize::from(determined);
        next += usize::from(numbered(next));
        let position = words.get(next).is_some_and(|w| {
            let listed = ranked(&w.norm).is_some() || w.is_any(SOMEWHERE);
            if determined {
                listed || w.is_any(EVERY)
            } else {
                // `erste kann weg`, `first one`; not the adverbs `erst`, `first`.
                listed
                    && (["e", "en", "es"].iter().any(|end| w.norm.ends_with(end))
                        || is(next + 1, &["one", "ones"]))
            }
        });
        if !position {
            continue;
        }
        next += 1;
        next += usize::from(numbered(next));
        // `the first one away`
        next += usize::from(is(next, &["davon", "one", "ones"]));
        // `die neueste und die älteste Notiz` share the noun.
        let shared = is(next, &["und", "and", "oder", "or"]) && {
            let second = next + 1 + usize::from(is(next + 1, ARTICLE));
            let every = words.iter().any(|w| w.is_any(EVERY));
            noun(second + 1) || every && kind(second + 1).is_some()
        };
        // A noun of the list: what follows it can still describe.
        let held = kind(next).or_else(|| kind(next + 1)).is_some_and(&listed);
        let after = if held {
            next..words.len()
        } else {
            next..next + 1
        };
        if noun(next)
            || noun(next + 1)
            || shared
            || excepted(&words, at)
            || after.clone().any(|i| from(i) || condition(i))
        {
            return Some(Said::Described);
        }
        names.extend(after.filter_map(named).map(|w| w.norm.clone()));
        said = Some(Said::Bare);
    }
    if names.is_empty() {
        said
    } else {
        Some(Said::Named(names))
    }
}

/// Whether all that the plans change has one of these words in its name.
fn means(turn: &Turn, names: &[String], index: &Index) -> bool {
    let Turn::Plans(plans) = turn else {
        return true;
    };
    plans
        .iter()
        .filter(|plan| plan.max_effect() != Effect::Observe)
        .flat_map(objects_of)
        .filter_map(|id| index.get(id))
        .all(|entry| {
            let own: Vec<&str> = entry.key().split(' ').collect();
            names.iter().any(|word| {
                own.iter()
                    .any(|own| own.starts_with(word.as_str()) || word.starts_with(own))
            })
        })
}

/// The objects of the last result at a position. `None` if none of them is of
/// the kind said, so that the goal means something else.
fn placed(objects: &[ObjectId], place: &Place, index: &Index) -> Option<Vec<ObjectId>> {
    let of_kind: Vec<ObjectId> = objects
        .iter()
        .copied()
        .filter(|id| {
            index.get(*id).is_some_and(|entry| {
                place
                    .kind
                    .is_none_or(|kind| kind_matches(kind, &entry.kind))
            })
        })
        .collect();
    if of_kind.is_empty() {
        return None;
    }
    let end = place.skip.saturating_add(place.count);
    let mut meant = pick(&of_kind, place.part, end, index);
    meant.drain(..place.skip.min(meant.len()));
    if place.but {
        let others = of_kind.into_iter().filter(|id| !meant.contains(id));
        return Some(others.collect());
    }
    Some(meant)
}

// ---- questions -------------------------------------------------------------

/// One candidate.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// Whose content can be shown with it.
    pub object: Option<ObjectId>,
    pub title: String,
    /// Kind, place and time.
    pub detail: String,
    pub icon: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
enum Open {
    /// Several meanings of a name; one plan each.
    Which(Vec<Proposal>),
    /// A name that nothing has.
    Instead { goal: String, missing: String },
    /// Something is not said: action and parameter.
    Value {
        goal: String,
        action: String,
        parameter: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    pub choices: Vec<Choice>,
    /// Also a text of the user's own is an answer.
    pub free: bool,
    open: Open,
}

fn detail(entry: &Entry, index: &Index, goal: &Goal<'_>) -> String {
    let texts = Texts::new(goal.locale);
    let kind = kind_name(&texts, &entry.kind);
    let time = goal.locale.relative(entry.modified, goal.now);
    match index.collections_of(entry.id).next() {
        Some(place) => {
            let place = texts.cond_in(quote(&place.name, goal.locale));
            alloc::format!("{kind} · {place} · {time}")
        }
        None => alloc::format!("{kind} · {time}"),
    }
}

fn choice(entry: &Entry, index: &Index, goal: &Goal<'_>) -> Choice {
    Choice {
        object: Some(entry.id),
        title: entry.name.clone(),
        detail: detail(entry, index, goal),
        icon: icon(&entry.kind),
    }
}

fn objects_of(plan: &Proposal) -> Vec<ObjectId> {
    let mut all = Vec::new();
    for step in &plan.steps {
        for argument in &step.arguments {
            crate::rules::objects_in(&argument.value, &mut all);
        }
    }
    all.retain(|id| step_of(*id).is_none());
    all
}

/// Which of these plans was meant.
fn which(plans: Vec<Proposal>, goal: &Goal<'_>, world: &World<'_>) -> Question {
    let texts = Texts::new(goal.locale);
    let all: Vec<Vec<ObjectId>> = plans.iter().map(objects_of).collect();
    let choices: Vec<Choice> = plans
        .iter()
        .zip(&all)
        .map(|(plan, own)| {
            let differs = own
                .iter()
                .find(|id| !all.iter().all(|other| other.contains(id)));
            match differs.and_then(|id| world.index.get(*id)) {
                Some(entry) => choice(entry, world.index, goal),
                None => Choice {
                    object: None,
                    title: plan.understanding.clone(),
                    detail: String::new(),
                    icon: "action",
                },
            }
        })
        .collect();
    let first = &choices[0].title;
    let same = choices.iter().all(|c| key(&c.title) == key(first));
    let mut text = match same {
        true => texts.ask_which(quote(first, goal.locale)),
        false => texts.ask_which_of().into(),
    };
    let others = plans.iter().map(|plan| plan.others).max().unwrap_or(0);
    if others > 0 {
        text = alloc::format!("{text} {}", texts.ask_others(i64::from(others)));
    }
    Question {
        text,
        choices,
        free: false,
        open: Open::Which(plans),
    }
}

/// Words that mean the same in the other language, as they begin in names.
const ALIKE: &[(&str, &str)] = &[
    ("shopping", "einkauf"),
    ("list", "liste"),
    ("note", "notiz"),
    ("recipe", "rezept"),
    ("meeting", "besprechung"),
    ("minutes", "protokoll"),
    ("plan", "plan"),
    ("travel", "reise"),
    ("holiday", "urlaub"),
    ("vacation", "urlaub"),
    ("garden", "garten"),
    ("picture", "bild"),
    ("photo", "foto"),
    ("budget", "budget"),
    ("password", "passwort"),
    ("letter", "brief"),
];

fn shares(name: &str, word: &str) -> bool {
    let begins = |own: &str, word: &str| {
        word.len() >= 3 && (own.starts_with(word) || word.starts_with(own) && own.len() >= 4)
    };
    name.split(' ').any(|own| {
        begins(own, word)
            || ALIKE.iter().any(|(en, de)| {
                word.starts_with(en) && own.contains(de) || word.starts_with(de) && own.contains(en)
            })
    })
}

/// What the user may have meant by a name nothing has: names that share a
/// word, then similar ones, then what was changed last.
fn candidates<'a>(name: &str, kinds: &[String], index: &'a Index) -> Vec<&'a Entry> {
    let wanted = |entry: &Entry| {
        !entry.is_internal()
            && !entry.recovery
            && (kinds.is_empty() || kinds.iter().any(|k| kind_matches(k, &entry.kind)))
    };
    let folded = key(name);
    let similar = index.find(name, wanted);
    let mut all: Vec<(usize, &Entry)> = index
        .entries()
        .iter()
        .enumerate()
        .filter(|(_, entry)| wanted(entry))
        .map(|(place, entry)| {
            let shared = folded
                .split(' ')
                .filter(|word| shares(entry.key(), word))
                .count();
            let near = similar.iter().find(|m| m.entry == place);
            (shared * 1000 + near.map_or(0, |m| m.score as usize), entry)
        })
        .collect();
    all.sort_by(|a, b| {
        (b.0.cmp(&a.0))
            .then(b.1.modified.cmp(&a.1.modified))
            .then(a.1.id.cmp(&b.1.id))
    });
    let related = all.iter().filter(|found| found.0 > 0).count();
    // With a related name, unrelated ones only distract.
    let most = if related > 0 {
        related.min(CHOICES)
    } else {
        CHOICES
    };
    all.into_iter().take(most).map(|found| found.1).collect()
}

/// Words that point at a result instead of naming something.
const REFERRING: &[&str] = &[
    "nur",
    "bloss",
    "only",
    "just",
    "alle",
    "alles",
    "all",
    "everything",
    "andere",
    "anderen",
    "anderes",
    "other",
    "others",
    "else",
    "rest",
    "uebrige",
    "uebrigen",
    "restliche",
    "restlichen",
    "davon",
    "sie",
    "them",
    "those",
    "these",
    "beide",
    "both",
    "beiden",
    "ausser",
    "except",
    "but",
    "nummer",
    "number",
    "obere",
    "oberen",
    "oberste",
    "obersten",
    "untere",
    "unteren",
    "unterste",
    "untersten",
    "top",
    "bottom",
    "vorige",
    "vorigen",
    "naechste",
    "naechsten",
    "next",
    "previous",
];
/// What can stand with them without making a name of it.
const BESIDE: &[&str] = &[
    "too", "of", "one", "ones", "wieder", "sofort", "treffer", "ergebnis", "eintrag", "hit",
    "result", "entry",
];

/// Whether words say which of a result, and are no name.
fn refers(name: &str) -> bool {
    let (all, _) = tokens(name);
    let words = words(&all);
    let points =
        |w: &&Token| w.is_any(REFERRING) || ranked(&w.norm).is_some() || number(&w.norm).is_some();
    words.iter().any(points)
        && words.iter().all(|w| {
            points(w)
                || w.is_any(ARTICLES)
                || w.is_any(AFTER)
                || w.is_any(BESIDE)
                || w.is_any(crate::words::FILLERS)
                || kind_word(w).is_some()
        })
}

/// The question an outcome asks for, if one short question helps.
fn question(
    goal: &Goal<'_>,
    world: &World<'_>,
    outcome: &Result<Vec<Proposal>, Misunderstanding>,
) -> Option<Question> {
    let texts = Texts::new(goal.locale);
    let index = world.index;
    match outcome {
        Ok(plans) if plans.len() > 1 => Some(which(plans.clone(), goal, world)),
        Err(Misunderstanding::Object(
            missing @ (Missing::Name { .. } | Missing::Collection(_)),
        )) => {
            let (name, kinds) = match missing {
                Missing::Name { text, .. } => (text, Vec::new()),
                Missing::Collection(name) => (name, alloc::vec![COLLECTION.to_string()]),
                _ => return None,
            };
            // The words have to be in the goal to be replaced, and be a
            // name: not part of a sentence that was read wrongly.
            let (words, _) = tokens(name);
            if !goal.text.contains(name.as_str()) || no_name(name, 4) {
                return None;
            }
            let found = candidates(name, &kinds, index);
            if found.is_empty() || words.iter().all(|word| word.is_any(ARTICLES)) {
                return None;
            }
            Some(Question {
                text: texts.ask_instead(quote(name, goal.locale)),
                choices: found
                    .into_iter()
                    .map(|entry| choice(entry, index, goal))
                    .collect(),
                free: true,
                open: Open::Instead {
                    goal: goal.text.into(),
                    missing: name.clone(),
                },
            })
        }
        Err(Misunderstanding::Argument { action, label }) => {
            let descriptor = world.catalogue.find(action)?;
            let parameter = descriptor.parameters.iter().find(|p| p.label == *label)?;
            let action_label = descriptor.label.clone();
            let collection = parameter.kinds.iter().any(|kind| kind == COLLECTION);
            let (text, choices) = match parameter.r#type {
                ValueType::Object => {
                    let found = candidates("", &parameter.kinds, index);
                    if found.is_empty() {
                        return None;
                    }
                    let text = match collection {
                        true => texts.ask_collection(action_label),
                        false => texts.ask_object(action_label),
                    };
                    let choices = found
                        .into_iter()
                        .map(|entry| choice(entry, index, goal))
                        .collect();
                    (text, choices)
                }
                ValueType::Text if parameter.choices.is_empty() => {
                    let text = match parameter.name.as_str() {
                        "name" => texts.ask_name(action_label),
                        _ => texts.ask_value(action_label, label),
                    };
                    (text, Vec::new())
                }
                _ => return None,
            };
            Some(Question {
                text,
                choices,
                free: true,
                open: Open::Value {
                    goal: goal.text.into(),
                    action: action.clone(),
                    parameter: parameter.name.clone(),
                },
            })
        }
        _ => None,
    }
}

// ---- answers ---------------------------------------------------------------

/// What an answer makes of the question.
#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Plans(Vec<Proposal>),
    /// Read this goal again.
    Read(String, Given),
    Cancel,
    /// No answer to the question; perhaps a new goal.
    Other,
}

const NO: &[&str] = &[
    "nein",
    "nee",
    "ne",
    "no",
    "nope",
    "keine",
    "keins",
    "keinen",
    "keines davon",
    "keine davon",
    "nichts",
    "none",
    "none of them",
    "neither",
    "abbrechen",
    "abbruch",
    "cancel",
    "stop",
    "stopp",
    "vergiss es",
];

fn ordinal(word: &str, count: usize) -> Option<usize> {
    let stem = word.trim_end_matches('.');
    if let Ok(n) = stem.parse::<usize>() {
        return (1..=count).contains(&n).then(|| n - 1);
    }
    let stem = ["en", "er", "es", "e"]
        .iter()
        .find_map(|end| stem.strip_suffix(end))
        .unwrap_or(stem);
    let n = match stem {
        "erst" | "first" | "eins" | "one" => 0,
        "zweit" | "second" | "zwei" | "two" => 1,
        "dritt" | "third" | "drei" | "three" => 2,
        "viert" | "fourth" | "vier" | "four" => 3,
        "letzt" | "last" => count.checked_sub(1)?,
        _ => return None,
    };
    (n < count).then_some(n)
}

/// The one candidate the words mean.
fn chosen(words_said: &str, question: &Question, world: &World<'_>) -> Option<usize> {
    let (all, _) = tokens(words_said);
    let list = words(&all);
    let count = question.choices.len();
    if count == 0 || list.is_empty() {
        return None;
    }
    const FILL: &[&str] = &[
        "die", "der", "das", "den", "dem", "the", "one", "ich", "meine", "nimm", "take", "bitte",
        "please", "in", "aus", "from", "von", "mit", "nummer", "number", "i", "mean", "meinte",
        "with", "that", "ist", "it", "is", "welche", "eine", "a",
    ];
    let meant: Vec<&Token> = list
        .iter()
        .copied()
        .filter(|w| !w.is_any(FILL) || list.len() == 1)
        .collect();
    let entry = |at: usize| {
        let id = question.choices[at].object?;
        world.index.get(id)
    };
    let only = |fits: &dyn Fn(usize) -> bool| {
        let mut all = (0..count).filter(|at| fits(*at));
        match (all.next(), all.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    };
    // A number or a place in the list.
    if let [one] = meant.as_slice()
        && let Some(at) = ordinal(&one.norm, count)
    {
        return Some(at);
    }
    // The newer or older one.
    let age = |word: &Token| {
        let stem = word
            .norm
            .trim_end_matches(['n', 'r', 's'])
            .trim_end_matches('e');
        match stem {
            "neu" | "neuer" | "neuest" | "new" | "newest" => Some(true),
            "alt" | "aelter" | "aeltest" | "old" | "oldest" | "olde" => Some(false),
            _ => match word.norm.as_str() {
                "neuere" | "neueren" | "newer" | "neueste" | "neuesten" => Some(true),
                "aeltere" | "aelteren" | "older" | "aelteste" => Some(false),
                _ => None,
            },
        }
    };
    if let Some(newer) = meant.iter().find_map(|word| age(word)) {
        let times = (0..count).filter_map(|at| Some((entry(at)?.modified, at)));
        let best = match newer {
            true => times.max(),
            false => times.min(),
        };
        return best.map(|found| found.1);
    }
    // The name, the collection it is in, or its kind.
    let said = said(&meant);
    if said.is_empty() {
        return None;
    }
    only(&|at| key(&question.choices[at].title) == key(&said))
        .or_else(|| {
            only(&|at| {
                entry(at).is_some_and(|entry| {
                    world
                        .index
                        .collections_of(entry.id)
                        .any(|place| meant.iter().any(|w| key(&place.name) == w.norm))
                })
            })
        })
        .or_else(|| {
            only(&|at| {
                meant.iter().all(|word| {
                    let title = key(&question.choices[at].title);
                    let kind = entry(at).is_some_and(|entry| {
                        kind_word(word).is_some_and(|k| kind_matches(k.0, &entry.kind))
                    });
                    kind || word.norm.len() >= 3
                        && title.split(' ').any(|t| t.starts_with(&word.norm))
                })
            })
        })
}

/// The goal with a name in place of words nothing is called.
fn replaced(goal: &str, missing: &str, id: ObjectId, index: &Index) -> Option<(String, Given)> {
    let entry = index.get(id)?;
    let unique = !index.has_twin(entry) && !entry.name.contains(['"', '“', '”', '„']);
    let (name, bound) = match unique || entry.is_collection() {
        true => (entry.name.as_str(), None),
        false => (BOUND, Some(id)),
    };
    let goal = goal.replacen(missing, &alloc::format!("\"{name}\""), 1);
    let given = Given {
        bound,
        ..Given::default()
    };
    Some((goal, given))
}

/// Takes an answer: the candidate at `choice`, or the words.
pub fn answer(
    question: &Question,
    choice: Option<usize>,
    words_said: &str,
    world: &World<'_>,
) -> Next {
    let text = words_said.trim();
    if choice.is_none() {
        let (all, _) = tokens(text);
        let said = said(&words(&all));
        if NO.contains(&said.as_str()) || TAKE_BACK.contains(&said.as_str()) {
            return Next::Cancel;
        }
    }
    let choice = choice
        .filter(|at| *at < question.choices.len())
        .or_else(|| chosen(text, question, world));
    let picked = choice.and_then(|at| question.choices[at].object);
    match &question.open {
        Open::Which(plans) => match choice.and_then(|at| plans.get(at)) {
            Some(plan) => Next::Plans(alloc::vec![plan.clone()]),
            None => Next::Other,
        },
        Open::Instead { goal, missing } => {
            let found = picked.or_else(|| {
                let found = world.index.find(text, |e| !e.is_internal() && !e.recovery);
                let best = found.first().filter(|m| m.score >= 90)?;
                Some(world.index.entries()[best.entry].id)
            });
            match found.and_then(|id| replaced(goal, missing, id, world.index)) {
                Some((goal, given)) => Next::Read(goal, given),
                None => Next::Other,
            }
        }
        Open::Value {
            goal,
            action,
            parameter,
        } => {
            let object = world
                .catalogue
                .find(action)
                .and_then(|a| a.parameters.iter().find(|p| p.name == *parameter))
                .is_some_and(|p| p.r#type == ValueType::Object);
            let value = match object {
                true => picked
                    .or_else(|| {
                        let found = world.index.find(text, |e| !e.is_internal() && !e.recovery);
                        let best = found.first().filter(|m| m.score >= 90)?;
                        Some(world.index.entries()[best.entry].id)
                    })
                    .map(Value::Object),
                false => {
                    let name = text.trim_matches(['"', '“', '”', '„', ' ']);
                    (!name.is_empty()).then(|| Value::Text(name.into()))
                }
            };
            match value {
                Some(value) => Next::Read(
                    goal.clone(),
                    Given {
                        argument: Some((action.clone(), parameter.clone(), value)),
                        ..Given::default()
                    },
                ),
                None => Next::Other,
            }
        }
    }
}

// ---- turns -----------------------------------------------------------------

/// What a goal or an answer comes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Turn {
    Plans(Vec<Proposal>),
    Question(Question),
    /// Plans that take back the last result first; `undo` is its token. The
    /// steps of the proposal are what is shown, `run` what is done after.
    Replace {
        shown: Proposal,
        run: Vec<Step>,
        undo: u64,
    },
    Not(Misunderstanding),
    Cancelled,
}

/// Reads a goal and decides what to say: plans, a question or why not.
pub async fn understand(
    interpreter: &impl Interpreter,
    knowledge: &impl Knowledge,
    goal: &Goal<'_>,
    given: &Given,
) -> Turn {
    let with = Goal {
        given: Some(given),
        ..*goal
    };
    let outcome = interpreter.propose(&with, knowledge).await;
    let asked = knowledge.look(|index, catalogue| {
        let world = World {
            index,
            catalogue,
            searches: &Default::default(),
        };
        question(&with, &world, &outcome)
    });
    // Asking which object is meant would offer one that was not.
    let pointing = matches!(
        &outcome,
        Err(Misunderstanding::Object(Missing::Name { text: name, .. }
            | Missing::Collection(name))) if refers(name)
    );
    if pointing {
        return Turn::Not(Misunderstanding::Unknown);
    }
    match (asked, outcome) {
        (Some(question), _) => Turn::Question(question),
        (None, Ok(plans)) => Turn::Plans(plans),
        (None, Err(why)) => Turn::Not(why),
    }
}

/// Whether one of the plans changes something.
fn changing(turn: &Turn) -> bool {
    matches!(turn, Turn::Plans(plans)
        if plans.iter().any(|plan| plan.max_effect() != Effect::Observe))
}

/// Whether all that the plans do is look, or change no object.
fn harmless(turn: &Turn) -> bool {
    matches!(turn, Turn::Plans(plans)
    if plans.iter().all(|plan| {
        // A task is found by its words, in whatever note has them.
        plan.max_effect() == Effect::Observe
            || objects_of(plan).is_empty() && plan.steps.iter().all(|s| s.action != TICK)
    }))
}

/// A goal about a position, read within the last result: `lösche die erste`.
/// `None` if the goal means something else.
async fn at_position(
    interpreter: &impl Interpreter,
    knowledge: &impl Knowledge,
    goal: &Goal<'_>,
    last: Result<&Done, Stale>,
) -> Option<Turn> {
    let place = position(goal.text);
    let objects = last.map_or(&[][..], |done| &done.objects);
    let said = knowledge.look(|index, _| {
        let clock = Clock {
            now: goal.now,
            zone: goal.locale.zone,
        };
        said_of(goal.text, index, &clock, |kind| {
            objects
                .iter()
                .filter_map(|id| index.get(*id))
                .any(|entry| kind_matches(kind, &entry.kind))
        })
    });
    if place.is_none() && matches!(said, None | Some(Said::Described)) {
        return None;
    }
    let alone = understand(interpreter, knowledge, goal, &Given::default()).await;
    let bare = match &said {
        Some(Said::Named(names)) => !knowledge.look(|index, _| means(&alone, names, index)),
        said => *said == Some(Said::Bare),
    };
    if place.is_none() && !bare {
        return None;
    }
    // `zeige die neuesten drei Notizen` says of what.
    let named = place.as_ref().is_some_and(|place| place.kind.is_some());
    if named && !changing(&alone) {
        return None;
    }
    let done = match last {
        Ok(done) if !done.objects.is_empty() => done,
        // Never change what a position in no list happens to hit.
        _ if named || matches!(alone, Turn::Not(_)) || harmless(&alone) => return None,
        Ok(_) => return Some(Turn::Not(Misunderstanding::Unknown)),
        Err(why) => return Some(Turn::Not(Misunderstanding::Forgotten(why))),
    };
    let Some(place) = place else {
        // Words that are not understood beside a position: nothing but what
        // changes no object may go on from here.
        return (!harmless(&alone)).then_some(Turn::Not(Misunderstanding::Unknown));
    };
    let meant = knowledge.look(|index, _| placed(&done.objects, &place, index))?;
    if meant.is_empty() {
        return Some(Turn::Not(Misunderstanding::Object(Missing::Nothing)));
    }
    let pronoun = if place.english { "them" } else { "sie" };
    let (before, after) = (&goal.text[..place.start], &goal.text[place.end..]);
    let text = alloc::format!("{before}{pronoun}{after}");
    let mut goals = match follow(&text) {
        Some(Follow::Continue(goals)) => goals,
        _ => Vec::new(),
    };
    // `die letzten zwei in die Sammlung Archiv`
    if before.trim().is_empty()
        && let Some(Follow::Continue(more)) = follow(after.trim())
    {
        goals.extend(more);
    }
    goals.push(text);
    let given = Given {
        last: meant,
        ..Given::default()
    };
    for text in &goals {
        let rewritten = Goal {
            text,
            focus: None,
            ..*goal
        };
        let turn = understand(interpreter, knowledge, &rewritten, &given).await;
        if let Turn::Plans(plans) = turn {
            return Some(Turn::Plans(shown_first(plans, &given.last)));
        }
    }
    Some(Turn::Not(Misunderstanding::Unknown))
}

/// A goal in the light of what was before.
pub async fn converse(
    interpreter: &impl Interpreter,
    knowledge: &impl Knowledge,
    goal: &Goal<'_>,
    memory: &Memory,
    now: i64,
) -> Turn {
    let follows = follow(goal.text);
    let last = memory.last(now);
    let stale = |why: Stale| Turn::Not(Misunderstanding::Forgotten(why));
    if !matches!(follows, Some(Follow::TakeBack | Follow::Narrow(..)))
        && let Some(turn) = at_position(interpreter, knowledge, goal, last).await
    {
        return turn;
    }
    match follows {
        Some(Follow::TakeBack) => match last {
            Ok(done) => take_back(done, goal, knowledge),
            Err(why) => stale(why),
        },
        Some(Follow::Narrow(part, count)) => match last {
            Ok(done) => narrowed(done, part, count, goal, knowledge),
            Err(why) => stale(why),
        },
        Some(Follow::Continue(goals)) => {
            let given = Given {
                last: last.map(|done| done.objects.clone()).unwrap_or_default(),
                ..Given::default()
            };
            if given.last.is_empty() {
                // With an object in view, `lösche sie` can mean that one.
                let turn = understand(interpreter, knowledge, goal, &Given::default()).await;
                let nothing = matches!(turn, Turn::Not(_)) || only_searches(&turn);
                // In a long goal `sie` mostly means something said in it.
                let (all, _) = tokens(goal.text);
                let refers =
                    words(&all).len() <= 6 || all.first().is_some_and(|first| first.is_any(AFTER));
                return match last {
                    Err(why) if nothing && refers => stale(why),
                    _ => turn,
                };
            }
            let mut first = None;
            for text in &goals {
                let rewritten = Goal { text, ..*goal };
                match understand(interpreter, knowledge, &rewritten, &given).await {
                    Turn::Plans(plans) => return Turn::Plans(shown_first(plans, &given.last)),
                    turn @ Turn::Question(_) => {
                        first.get_or_insert(turn);
                    }
                    Turn::Not(why) => {
                        first.get_or_insert(Turn::Not(why));
                    }
                    turn => return turn,
                }
            }
            // It may have been a goal of its own: `und jetzt das Design hell`.
            match understand(interpreter, knowledge, goal, &Given::default()).await {
                turn @ (Turn::Plans(_) | Turn::Question(_)) if !only_searches(&turn) => turn,
                turn => first.unwrap_or(turn),
            }
        }
        None => {
            let given = Given {
                last: match goal.focus {
                    Some(_) => Vec::new(),
                    None => last.map(|done| done.objects.clone()).unwrap_or_default(),
                },
                ..Given::default()
            };
            match understand(interpreter, knowledge, goal, &given).await {
                // A goal that means the same without the last result named
                // its objects itself.
                Turn::Plans(plans) if changes(&plans, &given.last) => {
                    match understand(interpreter, knowledge, goal, &Given::default()).await {
                        Turn::Plans(alone) if same_steps(&alone, &plans) => Turn::Plans(alone),
                        _ => Turn::Plans(shown_first(plans, &given.last)),
                    }
                }
                turn => turn,
            }
        }
    }
}

/// Whether the plan changes one of these objects.
fn touches(plan: &Proposal, objects: &[ObjectId]) -> bool {
    plan.max_effect() != Effect::Observe && objects_of(plan).iter().any(|id| objects.contains(id))
}

fn changes(plans: &[Proposal], objects: &[ObjectId]) -> bool {
    plans.iter().any(|plan| touches(plan, objects))
}

fn same_steps(one: &[Proposal], other: &[Proposal]) -> bool {
    one.iter()
        .map(|plan| &plan.steps)
        .eq(other.iter().map(|plan| &plan.steps))
}

/// Plans that change what was only referred to are shown before they run.
fn shown_first(mut plans: Vec<Proposal>, last: &[ObjectId]) -> Vec<Proposal> {
    for plan in &mut plans {
        if touches(plan, last) {
            plan.confidence = plan.confidence.min(SHOWN);
        }
    }
    plans
}

const UNDO: &str = "system.undo";
const FIND: &str = "object.find";
const TICK: &str = "task.tick";

/// A search for the words of a follow-up is not what they mean.
fn only_searches(turn: &Turn) -> bool {
    matches!(turn, Turn::Plans(plans)
        if plans.iter().all(|plan| plan.steps.iter().all(|step| step.action == FIND)))
}

fn take_back(done: &Done, goal: &Goal<'_>, knowledge: &impl Knowledge) -> Turn {
    let irreversible = strongest(&done.steps) == Effect::Irreversible;
    if done.undo == 0 || irreversible {
        return Turn::Not(Misunderstanding::NotTakenBack);
    }
    let texts = Texts::new(goal.locale);
    let shown = knowledge.look(|_, catalogue| {
        let effect = catalogue.find(UNDO)?.effect;
        let what = done.steps.iter().map(|step| step.description.as_str());
        let what = what.collect::<Vec<_>>().join(" ");
        let sentence = texts.take_back(what);
        Some(Proposal {
            understanding: sentence.clone(),
            steps: alloc::vec![Step {
                action: UNDO.into(),
                arguments: Vec::new(),
                description: sentence,
                effect,
            }],
            confidence: 100,
            others: 0,
        })
    });
    match shown {
        Some(shown) => Turn::Replace {
            shown,
            run: Vec::new(),
            undo: done.undo,
        },
        None => Turn::Not(Misunderstanding::Unknown),
    }
}

/// The part of the last result.
fn pick(objects: &[ObjectId], part: Part, count: usize, index: &Index) -> Vec<ObjectId> {
    let mut all: Vec<&Entry> = objects.iter().filter_map(|id| index.get(*id)).collect();
    match part {
        Part::First => {}
        Part::Last => all.reverse(),
        Part::Newest => all.sort_by_key(|entry| core::cmp::Reverse(entry.modified)),
        Part::Oldest => all.sort_by_key(|entry| entry.modified),
        Part::Largest => all.sort_by_key(|entry| core::cmp::Reverse(entry.size)),
        Part::Smallest => all.sort_by_key(|entry| entry.size),
    }
    all.truncate(count);
    if part == Part::Last {
        all.reverse();
    }
    all.into_iter().map(|entry| entry.id).collect()
}

/// The steps of a plan for only these of its objects. `None` if they cannot be
/// told apart that way.
fn only(steps: &[Step], keep: &[ObjectId], all: &[ObjectId]) -> Option<Vec<Step>> {
    // A copy, say, is in no argument: cutting down would repeat everything.
    let mut named = Vec::new();
    for argument in steps.iter().flat_map(|step| &step.arguments) {
        crate::rules::objects_in(&argument.value, &mut named);
    }
    if !all.iter().all(|id| named.contains(id)) {
        return None;
    }
    let dropped = |id: &ObjectId| all.contains(id) && !keep.contains(id);
    let mut out: Vec<Step> = Vec::new();
    // Where each step went.
    let mut moved: Vec<Option<usize>> = Vec::new();
    for step in steps {
        let mut step = step.clone();
        let mut none = false;
        for argument in &mut step.arguments {
            match &mut argument.value {
                Value::Object(id) => match step_of(*id) {
                    Some(made) => match moved.get(usize::from(made) - 1).copied().flatten() {
                        Some(now) => *id = crate::result_of(u8::try_from(now + 1).ok()?),
                        None => none = true,
                    },
                    None => none |= dropped(id),
                },
                Value::List(items) => {
                    let before = items.len();
                    items.retain(|item| !matches!(item, Value::Object(id) if dropped(id)));
                    none |= items.is_empty() && before > 0;
                }
                _ => {}
            }
        }
        moved.push((!none).then_some(out.len()));
        if !none {
            out.push(step);
        }
    }
    (!out.is_empty() && out.len() <= MAX_STEPS).then_some(out)
}

/// `nur die ersten zwei`: of a search, show these; of a change, take it back
/// and do it for these.
fn narrowed(
    done: &Done,
    part: Part,
    count: usize,
    goal: &Goal<'_>,
    knowledge: &impl Knowledge,
) -> Turn {
    let observed = strongest(&done.steps) == Effect::Observe;
    let irreversible = strongest(&done.steps) == Effect::Irreversible;
    if irreversible || !observed && done.undo == 0 {
        return Turn::Not(Misunderstanding::NotTakenBack);
    }
    let texts = Texts::new(goal.locale);
    knowledge.look(|index, catalogue| {
        let world = World {
            index,
            catalogue,
            searches: &Default::default(),
        };
        let keep = pick(&done.objects, part, count, index);
        if keep.is_empty() {
            return Turn::Not(Misunderstanding::Object(Missing::Nothing));
        }
        let list = Value::List(keep.iter().map(|id| Value::Object(*id)).collect());
        let mut steps = match observed {
            true => {
                let Some(find) = catalogue.find("object.find") else {
                    return Turn::Not(Misunderstanding::Unknown);
                };
                alloc::vec![Step {
                    action: find.id.clone(),
                    arguments: alloc::vec![synordel_contracts::common::Property {
                        name: "object".into(),
                        value: list,
                    }],
                    description: String::new(),
                    effect: find.effect,
                }]
            }
            false => match only(&done.steps, &keep, &done.objects) {
                Some(steps) => steps,
                None => return Turn::Not(Misunderstanding::NotTakenBack),
            },
        };
        describe_steps(&mut steps, goal, &world);
        let sentence: Vec<&str> = steps.iter().map(|s| s.description.as_str()).collect();
        let sentence = sentence.join(" ");
        let shown = Proposal {
            understanding: match observed {
                true => sentence,
                false => texts.take_back_then(sentence),
            },
            steps: steps.clone(),
            confidence: if observed { 100 } else { SHOWN },
            others: 0,
        };
        match observed {
            true => Turn::Plans(alloc::vec![shown]),
            false => Turn::Replace {
                shown,
                run: steps,
                undo: done.undo,
            },
        }
    })
}

/// The object [`BOUND`] means, for a goal that has one.
pub(crate) fn bound(goal: &Goal<'_>) -> Option<ObjectId> {
    goal.given.and_then(|given| given.bound)
}
