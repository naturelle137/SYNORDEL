//! The rules: goals to plans, without any model. Every decision can be traced
//! to a phrase of an action and a name in the store.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_action_kit::{Alike, MAX_LINES, Names, fill, further, quote, remark};
use synordel_contracts::actions::{ActionDescriptor, Effect, Parameter};
use synordel_contracts::common::{ObjectId, Property, Value, ValueType};
use synordel_contracts::intent::intent::Step;
use synordel_i18n::Locale;

use crate::catalogue::Catalogue;
use crate::index::{COLLECTION, CONTEXT, Entry, Index};
use crate::moments::{Clock, number, parse};
use crate::phrase::{Alignment, Bind, Element, Mode, Pattern};
use crate::reference::{
    Filter, Found, Missing, Order, Scope, Target, Trouble, Want, describe, not_understood, raw,
    resolve,
};
use crate::sets::{self, Without};
use crate::words::{
    FILLERS, Kind, SPOKEN, Token, fold, is_sentence, key, tokens, tolerance, typos,
};
use crate::{Goal, Misunderstanding, Proposal, Search, Texts, World, calc, result_of, step_of};

/// Steps a plan may have.
pub const MAX_STEPS: usize = 128;
/// Steps of all plans of one goal: they have to fit into one message.
const MAX_ALL_STEPS: usize = 200;
/// An action that takes one object is repeated for at most this many.
const MAX_REPEATS: usize = 100;
/// Objects the sentence about a step names; of more it says how many and why.
pub const NAMED: usize = 8;
/// Places where a goal can be split.
const MAX_JOINTS: usize = 6;
/// Readings of one part that are followed further.
const KEPT: usize = 4;
/// Below this a reading is a guess.
const LEAST: i32 = 45;
/// Doubt that has a plan shown before it runs.
const GUESS: i32 = 15;
/// Alternatives this close to the best one are shown.
const CLOSE: i32 = 3;

/// What the rules make of a goal.
pub enum Reading {
    Plans(Vec<Proposal>),
    /// Look which objects contain this and ask again.
    Search(Search),
    Not(Misunderstanding),
}

#[derive(Clone, Debug)]
struct Draft {
    steps: Vec<Step>,
    /// How sure the reading is, shown to the user.
    confidence: i32,
    /// For the choice between readings.
    rank: i32,
    last: Option<Target>,
    /// Objects this plan makes: name as compared, kind, step.
    made: Vec<(String, Option<String>, u8)>,
    /// Meanings of a name that are not followed.
    others: u32,
    /// A collection was named to say where the objects are.
    scoped: bool,
    /// Sets that were described, with their descriptions.
    sets: Vec<(Vec<ObjectId>, Box<Filter>)>,
    /// Sets that were put together with `und`.
    unions: Vec<Vec<ObjectId>>,
    /// A slot had a condition; something was left out of a set.
    conditional: bool,
    excluding: bool,
    /// A free text that has a word of a condition.
    swallowed: Option<String>,
    /// A free text that only says which objects: `die Bilder`.
    described: bool,
}

impl Draft {
    fn start() -> Draft {
        Draft {
            steps: Vec::new(),
            confidence: 100,
            rank: 100,
            last: None,
            made: Vec::new(),
            others: 0,
            scoped: false,
            sets: Vec::new(),
            unions: Vec::new(),
            conditional: false,
            excluding: false,
            swallowed: None,
            described: false,
        }
    }

    fn lower(&mut self, confidence: i32, rank: i32) {
        self.confidence = self.confidence.min(100 - confidence);
        self.rank -= rank;
    }
}

/// The objects of one parameter were those in the collection of another.
#[derive(Clone)]
struct Within {
    objects: String,
    /// Where the words for the collection begin.
    slot: usize,
    source: String,
}

struct Rules<'a> {
    goal: &'a Goal<'a>,
    world: &'a World<'a>,
    clock: Clock,
    tokens: &'a [Token],
    /// Where parts can end: token index and number of joining words.
    joints: Vec<(usize, usize)>,
    /// The best guess of what is wrong, with how far it got.
    trouble: RefCell<(u32, Misunderstanding)>,
    search: RefCell<Option<Search>>,
    /// The collection the objects being read are taken from.
    inside: Cell<Option<ObjectId>>,
}

/// Openings that say nothing about the goal. Longer ones first.
const OPENINGS: &[&[&str]] = &[
    &["ich", "moechte", ",", "dass", "du"],
    &["ich", "will", ",", "dass", "du"],
    &["ich", "moechte", "dass", "du"],
    &["ich", "will", "dass", "du"],
    &["ich", "wuerde", "gerne"],
    &["ich", "wuerde", "gern"],
    &["ich", "moechte", "gerne"],
    &["ich", "moechte", "gern"],
    &["i", "would", "like", "you", "to"],
    &["i", "would", "like", "to"],
    &["i'd", "like", "you", "to"],
    &["i'd", "like", "to"],
    &["i", "want", "you", "to"],
    &["i", "want", "to"],
    &["i", "need", "to"],
    &["i", "need", "you", "to"],
    &["kannst", "du"],
    &["kann", "ich"],
    &["koennte", "ich"],
    &["can", "i"],
    &["may", "i"],
    &["could", "i"],
    &["koenntest", "du"],
    &["wuerdest", "du"],
    &["magst", "du"],
    &["koennen", "sie"],
    &["koennten", "sie"],
    &["wuerden", "sie"],
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["will", "you"],
    &["ich", "moechte"],
    &["ich", "will"],
    &["ich", "muss"],
    &["ich", "wuerde"],
    &["ich", "brauche"],
    &["ich", "haette"],
    &["wir", "wollen"],
    &["wir", "muessen"],
    &["i", "need"],
    &["i", "want"],
    &["lass", "uns"],
    &["let's"],
    &["lets"],
    &["let", "us"],
    &["hallo"],
    &["hey"],
    &["hi"],
    &["hello"],
    &["ok"],
    &["okay"],
    &["also"],
    &["so"],
    &["synordel"],
    &[","],
    &["und"],
    &["and"],
];

const JOINTS: &[&str] = &[
    "und",
    "dann",
    "danach",
    "anschliessend",
    "and",
    "then",
    "afterwards",
    ",",
    ";",
    ".",
    "sowie",
    "zuletzt",
    "zuerst",
    "first",
];

fn strip(mut tokens: &[Token]) -> &[Token] {
    loop {
        let opening = OPENINGS.iter().find(|opening| {
            tokens.len() > opening.len()
                && opening
                    .iter()
                    .zip(tokens)
                    .all(|(word, token)| token.is(word))
        });
        match opening {
            Some(opening) => tokens = &tokens[opening.len()..],
            None => return tokens,
        }
    }
}

/// Reads a goal. Pure: the same goal in the same world gives the same plans.
pub fn read(goal: &Goal<'_>, world: &World<'_>) -> Reading {
    let text = goal.text;
    if let Some(plan) = calculation(goal, world.catalogue) {
        return Reading::Plans(alloc::vec![plan]);
    }
    let (all, complete) = tokens(text);
    if !complete {
        // Long texts can only be dictated: the start says what to do with it.
        let end = all.last().map_or(0, |token| token.end);
        return long(goal, world, &all, end);
    }
    let mut end = all.len();
    while end > 0 && (all[end - 1].is_any(&[".", "!", "?", "danke", "thanks", ","])) {
        end -= 1;
    }
    let words = without_fillers(text, strip(&all[..end]));
    if words.is_empty() {
        return Reading::Not(Misunderstanding::Empty);
    }
    start(goal, world, &words)
}

fn without_fillers(text: &str, tokens: &[Token]) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    for (index, token) in tokens.iter().enumerate() {
        // `Einfach Kochen` with a capital letter is a name.
        let small = text[token.start..].starts_with(char::is_lowercase) || index == 0;
        // After a colon every word counts.
        let dictated = out.iter().any(|t: &Token| t.is(":"));
        if small && !dictated && token.is_any(FILLERS) && tokens.len() > 1 {
            continue;
        }
        // `und auch die …`, `and also all …` say no more than `und`. Left in,
        // the part behind would not belong to the list, and the one before
        // would be read on its own. Before a bare name the word stays: it may
        // be a second collection to take something from.
        let described = tokens.get(index + 1).is_some_and(|next| {
            next.is_any(crate::reference::ARTICLES)
                || next.is_any(&["alle", "alles", "all", "everything"])
                || crate::reference::kind_word(next).is_some()
        });
        let after = out.last().filter(|before| before.is_any(JOINTS));
        let sentence = after.is_some_and(|before| before.is_any(&[".", ";"]));
        if (small || sentence)
            && !dictated
            && after.is_some()
            && token.is_any(&["auch", "also"])
            && described
        {
            continue;
        }
        let mut token = token.clone();
        let spoken = SPOKEN.iter().find(|(spoken, _)| token.is(spoken));
        if let Some((_, written)) = spoken.filter(|_| small && !dictated && index > 0) {
            // `'ne`: the mark belongs to it.
            out.pop_if(|before| before.is("'") && before.end == token.start);
            token.norm = (*written).into();
        }
        out.push(token);
    }
    strip(&out).to_vec()
}

fn long(goal: &Goal<'_>, world: &World<'_>, all: &[Token], _end: usize) -> Reading {
    let words = without_fillers(goal.text, strip(all));
    let Some(colon) = words
        .iter()
        .position(|token| token.is(":"))
        .filter(|at| *at < 10)
    else {
        return Reading::Not(Misunderstanding::TooLong);
    };
    // The words after the colon are not looked at, only their beginning.
    start(goal, world, &words[..(colon + 2).min(words.len())])
}

fn start(goal: &Goal<'_>, world: &World<'_>, words: &[Token]) -> Reading {
    let mut joints: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        // What follows a colon is dictated.
        if words[at].is(":") {
            break;
        }
        let mut length = 0;
        while words
            .get(at + length)
            .is_some_and(|token| token.is_any(JOINTS))
        {
            length += 1;
        }
        if length > 0 && at > 0 && at + length < words.len() {
            joints.push((at, length));
        }
        at += length.max(1);
    }
    joints.truncate(MAX_JOINTS);
    let rules = Rules {
        goal,
        world,
        clock: Clock {
            now: goal.now,
            zone: goal.locale.zone,
        },
        tokens: words,
        joints,
        trouble: RefCell::new((0, Misunderstanding::Unknown)),
        search: RefCell::new(None),
        inside: Cell::new(None),
    };
    let mut first = Draft::start();
    if let Some(given) = goal.given.filter(|given| !given.last.is_empty()) {
        first.last = Some(Target::Objects(given.last.clone()));
    }
    let mut drafts = rules.follow(0, &first);
    if let Some(wanted) = rules.search.take() {
        return Reading::Search(wanted);
    }
    drafts.retain(|draft| draft.rank >= LEAST);
    drafts.sort_by_key(|draft| core::cmp::Reverse(draft.rank));
    let mut plans: Vec<Proposal> = Vec::new();
    let best = drafts.first().map_or(0, |draft| draft.rank);
    for draft in drafts
        .into_iter()
        .take_while(|draft| draft.rank + CLOSE >= best)
    {
        if plans.len() < 4 && !plans.iter().any(|plan| plan.same(&draft.steps)) {
            plans.push(finish(draft, goal, world));
        }
    }
    // `lock the screen` is no typing error of `look for the screen`.
    let searches = |plan: &Proposal| plan.steps.iter().all(|step| step.action == "object.find");
    if crate::advice::unavailable(words).is_some() && plans.iter().all(searches) {
        plans.clear();
    }
    if plans.is_empty() {
        let why = match crate::advice::unavailable(words) {
            Some(what) => Misunderstanding::Unavailable(what),
            None => rules.trouble.into_inner().1,
        };
        return Reading::Not(why);
    }
    let steps = plans.iter().map(|plan| plan.steps.len()).sum::<usize>();
    if steps > MAX_ALL_STEPS {
        return Reading::Not(Misunderstanding::TooMany(steps));
    }
    Reading::Plans(plans)
}

fn calculation(goal: &Goal<'_>, catalogue: &Catalogue) -> Option<Proposal> {
    const ACTION: &str = "system.calculate";
    let action = catalogue.find(ACTION)?;
    let answer = calc::calculate(goal.text, goal.locale)?;
    let arguments = alloc::vec![Property {
        name: "expression".into(),
        value: Value::Text(goal.text.trim().into()),
    }];
    Some(Proposal {
        others: 0,
        understanding: alloc::format!("{} = {}", answer.question, answer.result),
        steps: alloc::vec![Step {
            action: ACTION.into(),
            description: fill(action, &arguments, &|_| None, goal.locale, goal.now),
            arguments,
            effect: action.effect,
        }],
        confidence: 100,
    })
}

/// Writes the sentences.
fn finish(mut draft: Draft, goal: &Goal<'_>, world: &World<'_>) -> Proposal {
    describe_with(&mut draft.steps, &draft.sets, goal, world);
    let texts = Texts::new(goal.locale);
    let mut understanding = String::new();
    let sentences = sentences(&draft, goal, world);
    let count = sentences.len();
    for (index, sentence) in sentences.iter().enumerate() {
        if index == 0 {
            understanding.push_str(sentence);
            continue;
        }
        understanding.push_str(if index + 1 == count {
            texts.and()
        } else {
            ", "
        });
        // `Create …, rename …`: a small letter where the language wants it.
        let mut chars = sentence.chars();
        if goal.locale.language == synordel_i18n::Language::English
            && let Some(first) = chars.next()
        {
            understanding.extend(first.to_lowercase());
        }
        understanding.push_str(chars.as_str());
    }
    Proposal {
        others: draft.others,
        understanding,
        steps: draft.steps,
        confidence: draft.confidence.clamp(1, 100) as u32,
    }
}

/// One sentence per step, but one for all steps that only repeat an action for
/// more objects than are named.
fn sentences(draft: &Draft, goal: &Goal<'_>, world: &World<'_>) -> Vec<String> {
    let mut out = Vec::new();
    for run in draft.steps.chunk_by(|a, b| a.action == b.action) {
        let action = world.catalogue.find(&run[0].action);
        let Some(action) = action.filter(|_| run.len() > NAMED) else {
            out.extend(run.iter().map(|step| step.description.clone()));
            continue;
        };
        let mut arguments = run[0].arguments.clone();
        for argument in &mut arguments {
            let mut values: Vec<Value> = Vec::new();
            for step in run {
                let own = step.arguments.iter().find(|a| a.name == argument.name);
                let items = match own.map(|own| &own.value) {
                    Some(Value::List(items)) => items.clone(),
                    Some(value) => alloc::vec![value.clone()],
                    None => Vec::new(),
                };
                for item in items {
                    if !values.contains(&item) {
                        values.push(item);
                    }
                }
            }
            if values.len() > 1 {
                argument.value = Value::List(values);
            }
        }
        let names = Known {
            made: made(&draft.steps),
            sets: &draft.sets,
            goal,
            world,
        };
        out.push(fill(action, &arguments, &names, goal.locale, goal.now));
    }
    out
}

/// What each step makes, as far as it has a name.
fn made(steps: &[Step]) -> Vec<Option<String>> {
    steps
        .iter()
        .map(|step| {
            step.arguments
                .iter()
                .find_map(|argument| match &argument.value {
                    Value::Text(text) => Some(text.clone()),
                    _ => None,
                })
        })
        .collect()
}

/// Fills in `description` with the names of objects and of what earlier steps
/// make.
pub fn describe_steps(steps: &mut [Step], goal: &Goal<'_>, world: &World<'_>) {
    describe_with(steps, &[], goal, world);
}

fn describe_with(
    steps: &mut [Step],
    sets: &[(Vec<ObjectId>, Box<Filter>)],
    goal: &Goal<'_>,
    world: &World<'_>,
) {
    let names = Known {
        made: made(steps),
        sets,
        goal,
        world,
    };
    for step in steps {
        if let Some(action) = world.catalogue.find(&step.action) {
            step.description = fill(action, &step.arguments, &names, goal.locale, goal.now);
        }
    }
}

/// Names in the sentences of a plan.
struct Known<'a> {
    /// What each step makes.
    made: Vec<Option<String>>,
    sets: &'a [(Vec<ObjectId>, Box<Filter>)],
    goal: &'a Goal<'a>,
    world: &'a World<'a>,
}

impl Names for Known<'_> {
    fn name(&self, id: ObjectId) -> Option<String> {
        match step_of(id) {
            Some(step) => self.made.get(usize::from(step).checked_sub(1)?)?.clone(),
            None => self.world.index.get(id).map(|entry| entry.name.clone()),
        }
    }

    /// Where it is and when it was changed, if others have the same name.
    fn remark(&self, id: ObjectId) -> Option<String> {
        let index = self.world.index;
        let entry = index.get(id).filter(|entry| index.has_twin(entry))?;
        Some(tell_apart(entry, index, self.goal.locale))
    }

    fn most(&self) -> usize {
        NAMED
    }

    /// `12 Notizen (zuletzt geändert vor dem …)`.
    fn group(&self, items: &[Value]) -> Option<String> {
        let mut all = Vec::new();
        items.iter().for_each(|item| objects_in(item, &mut all));
        if all.len() != items.len() {
            return None;
        }
        let set = self
            .sets
            .iter()
            .find(|(set, _)| all.iter().all(|id| set.contains(id)));
        let filter = set.map(|(_, filter)| filter.as_ref());
        let texts = Texts::new(self.goal.locale);
        let count = self.goal.locale.number(all.len() as i64);
        let noun = noun(filter.and_then(|filter| filter.kind), &texts);
        let mut out = alloc::format!("{count} {noun}");
        let told = filter.map_or_else(Vec::new, |filter| self.told(filter));
        if !told.is_empty() {
            out = alloc::format!("{out} ({})", told.join(", "));
        }
        Some(out)
    }
}

fn noun(kind: Option<&str>, texts: &Texts) -> String {
    let noun = match kind {
        Some("text/note") => texts.many_notes(),
        Some(COLLECTION) => texts.many_collections(),
        Some("image/*") => texts.many_images(),
        Some("text/*") => texts.many_texts(),
        Some("audio/*") => texts.many_audio(),
        Some("video/*") => texts.many_videos(),
        _ => texts.many_objects(),
    };
    noun.into()
}

/// `die neuesten 3 Notizen`, `das größte Bild`.
fn counted(count: usize, order: Order, kind: Option<&str>, locale: Locale) -> String {
    let texts = Texts::new(locale);
    let which: String = match order {
        Order::Newest => texts.which_newest(),
        Order::Oldest => texts.which_oldest(),
        Order::Largest => texts.which_largest(),
        Order::Smallest => texts.which_smallest(),
    }
    .into();
    if count != 1 {
        let count = locale.number(count as i64);
        return texts.counted_many(which, count, noun(kind, &texts));
    }
    match kind {
        Some("text/note") => texts.one_note(which),
        Some(COLLECTION) => texts.one_collection(which),
        Some("image/*") => texts.one_image(which),
        Some("text/*") => texts.one_text(which),
        Some("audio/*") => texts.one_audio(which),
        Some("video/*") => texts.one_video(which),
        _ => texts.one_object(which),
    }
}

impl Known<'_> {
    /// The conditions of a set, one by one.
    fn told(&self, filter: &Filter) -> Vec<String> {
        let (locale, index) = (self.goal.locale, self.world.index);
        let texts = Texts::new(locale);
        let name = |id: ObjectId| index.get(id).map(|entry| quote(&entry.name, locale));
        let mut out: Vec<String> = Vec::new();
        let places: Vec<String> = filter.places().filter_map(name).collect();
        if !places.is_empty() {
            out.push(texts.cond_in(places.join(texts.and())));
        }
        if let Some(range) = filter.range {
            out.push(match (range.from, range.to) {
                (Some(from), Some(to)) => {
                    texts.cond_between(locale.date_time(from), locale.date_time(to))
                }
                (Some(from), None) => texts.cond_since(locale.date_time(from)),
                (None, to) => texts.cond_before(locale.date_time(to.unwrap_or(self.goal.now))),
            });
        }
        if let Some(time) = filter.older {
            out.push(texts.cond_older(locale.date_time(time)));
        }
        if let Some(time) = filter.newer {
            out.push(texts.cond_newer(locale.date_time(time)));
        }
        if let Some(text) = &filter.text {
            out.push(texts.cond_about(quote(text, locale)));
        }
        if let Some(name) = &filter.name {
            out.push(texts.cond_named(quote(name, locale)));
        }
        if let Some(tag) = &filter.tag {
            out.push(texts.cond_tag(quote(tag, locale)));
        }
        if filter.untagged {
            out.push(texts.cond_untagged().into());
        }
        for tag in &filter.without_tags {
            out.push(texts.cond_without_tag(quote(tag, locale)));
        }
        if filter.loose {
            out.push(texts.cond_loose().into());
        }
        if filter.recovery == Some(true) {
            out.push(texts.cond_recovery().into());
        }
        if let Some((count, order)) = filter.count {
            let count = locale.number(count as i64);
            out.push(match order {
                Order::Newest => texts.cond_newest(count),
                Order::Oldest => texts.cond_oldest(count),
                Order::Largest => texts.cond_largest(count),
                Order::Smallest => texts.cond_smallest(count),
            });
        }
        for without in &filter.without {
            // `ohne die neuesten 3 Notizen`: a number needs its noun.
            if let Without::Filter(inner) = without
                && let Some((count, order)) = inner.count
            {
                let kind = inner.kind.or(filter.kind);
                let mut rest = Filter::clone(inner);
                rest.count = None;
                let mut told = self.told(&rest);
                told.insert(0, counted(count, order, kind, locale));
                out.push(texts.cond_but(told.join(" ")));
                continue;
            }
            let what = match without {
                Without::Objects(all) => {
                    let in_one = |id: &ObjectId| all.iter().any(|of| index.contains(*of, *id));
                    let said = all.iter().copied().filter(|id| !in_one(id));
                    let names: Vec<String> = said.take(NAMED).filter_map(name).collect();
                    names.join(", ")
                }
                Without::Filter(inner) => {
                    let mut told = self.told(inner);
                    // Of the same kind, it goes without saying.
                    if inner.kind.is_some() && inner.kind != filter.kind {
                        told.insert(0, noun(inner.kind, &texts));
                    }
                    told.join(" ")
                }
            };
            out.push(texts.cond_except(what));
        }
        out
    }
}

fn alike<'a>(entry: &Entry, index: &'a Index) -> Alike<'a> {
    Alike {
        id: entry.id,
        recovery: entry.recovery,
        collection: index
            .collections_of(entry.id)
            .next()
            .map(|found| found.name.as_str()),
        created: entry.created,
        modified: entry.modified,
    }
}

fn tell_apart(entry: &Entry, index: &Index, locale: Locale) -> String {
    let others = index.twins(entry).map(|other| alike(other, index));
    remark(&alike(entry, index), others, locale)
}

/// Lines of [`objects`] at once: they have to fit into one message.
pub const PAGE: usize = 200;

/// The objects these steps change, one line each, from line `from` on: what a
/// count in a sentence stands for. A place they go to is none of them, unless
/// it differs from step to step.
pub fn objects(steps: &[Step], index: &Index, locale: Locale, from: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut seen = BTreeSet::new();
    for run in steps.chunk_by(|a, b| a.action == b.action) {
        for step in run {
            for argument in &step.arguments {
                let differs = || {
                    let same = |other: &Step| other.arguments.contains(argument);
                    !run.iter().all(same)
                };
                if matches!(argument.value, Value::List(_)) || run.len() == 1 || differs() {
                    let mut own = Vec::new();
                    objects_in(&argument.value, &mut own);
                    all.extend(own.into_iter().filter(|id| seen.insert(*id)));
                }
            }
        }
    }
    all.into_iter()
        .filter_map(|id| index.get(id))
        .skip(from)
        .take(PAGE)
        .map(|entry| line(entry, index, locale))
        .collect()
}

fn line(entry: &Entry, index: &Index, locale: Locale) -> String {
    let name = quote(&entry.name, locale);
    alloc::format!("{name} ({})", tell_apart(entry, index, locale))
}

/// The objects of a step, one line each: what `und 5 weitere` stands for.
pub fn items(step: &Step, index: &Index, locale: Locale) -> Vec<String> {
    let mut all = Vec::new();
    for argument in &step.arguments {
        if matches!(argument.value, Value::List(_)) {
            objects_in(&argument.value, &mut all);
        }
    }
    let mut lines: Vec<String> = all
        .iter()
        .take(MAX_LINES)
        .filter_map(|id| index.get(*id))
        .map(|entry| line(entry, index, locale))
        .collect();
    if all.len() > MAX_LINES {
        lines.push(further(all.len() - MAX_LINES, locale));
    }
    lines
}

impl Rules<'_> {
    fn note(&self, mut progress: u32, trouble: Misunderstanding) {
        // What was not understood of a condition is the thing to say.
        if matches!(trouble, Misunderstanding::Object(Missing::Condition(_))) {
            progress += 1000;
        }
        let mut best = self.trouble.borrow_mut();
        if progress > best.0 {
            *best = (progress, trouble);
        }
    }

    /// All readings of the goal from token `at` on, after `before`.
    fn follow(&self, at: usize, before: &Draft) -> Vec<Draft> {
        let mut out = self.part(at, self.tokens.len(), before);
        for &(joint, length) in self.joints.iter().filter(|joint| joint.0 > at) {
            for first in self.part(at, joint, before) {
                let next = joint + length;
                let mut rest = self.follow(next, &first);
                // Two short parts are worth more than one long name.
                rest.iter_mut().for_each(|draft| draft.rank -= 1);
                out.append(&mut rest);
            }
            if out.len() > 64 {
                break;
            }
        }
        out.sort_by_key(|draft| core::cmp::Reverse(draft.rank));
        out.truncate(4 * KEPT);
        out
    }

    /// All readings of the tokens `from..to` as one action.
    fn part(&self, from: usize, to: usize, before: &Draft) -> Vec<Draft> {
        let whole = strip(&self.tokens[from..to]);
        let mut end = whole.len();
        while end > 0 && whole[end - 1].kind == Kind::Mark && !whole[end - 1].is(":") {
            end -= 1;
        }
        // `und lösche dann …`
        let words: Vec<Token> = whole[..end]
            .iter()
            .filter(|token| {
                !token.is_any(&[
                    "dann",
                    "danach",
                    "anschliessend",
                    "then",
                    "afterwards",
                    "zuerst",
                    "zunaechst",
                ])
            })
            .cloned()
            .collect();
        if words.is_empty() || before.steps.len() >= MAX_STEPS {
            return Vec::new();
        }
        let alone = from == 0 && to == self.tokens.len();
        let mut out = self.match_all(&words, before, alone, false);
        // `Öffne A und B`, `Erstelle eine Notiz A und eine Sammlung B`: the
        // verb counts for the second part, too.
        if out.is_empty() && from > 0 {
            let mut longer = alloc::vec![self.tokens[0].clone()];
            longer.extend(words);
            // `außer Einkauf und Ideen`, `Notizen und Bilder ohne Schlagwort`:
            // what follows a condition, or has one, is easily part of it.
            let begins = longer.get(1).is_some_and(|t| {
                t.is_any(crate::reference::ARTICLES) || t.is_any(&["alle", "all"])
            });
            let marked = sets::first_marker(&longer[1..]).is_some();
            // `die Bilder in Urlaub und die Notizen nach Archiv`: what was
            // `in` somewhere is where it is, not where it goes, if the next
            // part goes elsewhere.
            let place =
                |token: &&Token| token.is_any(&["in", "im", "into", "nach", "zu", "zur", "to"]);
            let inside = |token: &Token| token.is_any(&["in", "im"]);
            let earlier = self.tokens[..from].iter().rfind(place);
            let elsewhere = !before.sets.is_empty()
                && earlier.is_some_and(inside)
                && longer
                    .iter()
                    .rfind(place)
                    .is_some_and(|later| !inside(later));
            // `Add the pictures in Urlaub and …`: read as writing “the
            // pictures” down, the verb does not mean objects for what follows.
            let unclear = before.excluding
                || before.described
                || elsewhere
                || (before.conditional || marked) && !begins;
            if !unclear {
                out = self.match_all(&longer, before, false, true);
            } else {
                // Said only if nothing else is.
                let condition = Missing::Condition(raw(self.goal.text, &longer[1..]));
                let mut best = self.trouble.borrow_mut();
                if best.0 == 0 {
                    *best = (1, Misunderstanding::Object(condition));
                }
            }
            // `Entferne A und B aus Y` takes both out of Y; it never deletes
            // the first of them.
            let deleted = before
                .steps
                .last()
                .is_some_and(|step| step.action == "object.discard");
            out.retain(|draft| {
                let steps = &draft.steps[before.steps.len()..];
                !deleted || !steps.iter().any(|step| step.action == "collection.remove")
            });
            // `Lösche alle Notizen in A und B`: whatever B is, the collection
            // itself only goes if it is called one.
            let called = longer
                .iter()
                .any(|token| crate::reference::kind_word(token).is_some_and(|k| k.0 == COLLECTION));
            if before.scoped && !called {
                out.retain(|draft| {
                    let steps = &draft.steps[before.steps.len()..];
                    !steps.iter().any(|step| self.takes_collection(step))
                });
            }
            // `… in A und Ideen und B`: B still follows A.
            out.iter_mut()
                .for_each(|draft| draft.scoped |= before.scoped);
            out.iter_mut().for_each(|draft| draft.rank -= 12);
        }
        out
    }

    /// Whether the step changes a collection itself.
    fn takes_collection(&self, step: &Step) -> bool {
        let Some(action) = self.world.catalogue.find(&step.action) else {
            return false;
        };
        let index = self.world.index;
        step.effect != Effect::Observe
            && step.arguments.iter().any(|argument| {
                let into = action.parameters.iter().any(|parameter| {
                    parameter.name == argument.name
                        && parameter.kinds.iter().any(|kind| kind == COLLECTION)
                });
                let mut all = Vec::new();
                objects_in(&argument.value, &mut all);
                !into
                    && all
                        .iter()
                        .any(|id| index.get(*id).is_some_and(Entry::is_collection))
            })
    }

    /// `repeated`: the verb was said before, so there has to be more than it.
    fn match_all(
        &self,
        words: &[Token],
        before: &Draft,
        alone: bool,
        repeated: bool,
    ) -> Vec<Draft> {
        let reading = self.world.catalogue.vocabulary.read(words);
        let mut out: Vec<Draft> = Vec::new();
        // The words can mean taking something out of a collection.
        let mut taking = false;
        for pattern in &self.world.catalogue.patterns {
            if pattern.is_bare() && !alone {
                continue;
            }
            let action = &self.world.catalogue.actions[pattern.action];
            for alignment in pattern.align(words, &reading) {
                taking |= action.id == "collection.remove"
                    && alignment.binds.iter().any(|bind| {
                        let parameter = bind.parameter.map(|index| &action.parameters[index]);
                        parameter.is_some_and(|p| !p.many)
                            && self.collection(&words[bind.from..bind.to]).is_ok()
                    });
                let free = alignment.binds.iter().any(|bind| {
                    let parameter = bind.parameter.map(|index| &action.parameters[index]);
                    parameter.is_none_or(|p| p.r#type != ValueType::Object && p.choices.is_empty())
                });
                if repeated && free && alignment.literals < 2 {
                    continue;
                }
                for draft in self.build(pattern, &alignment, words, before) {
                    let same = out.iter_mut().find(|other| other.steps == draft.steps);
                    match same {
                        Some(other) if other.rank < draft.rank => *other = draft,
                        Some(_) => {}
                        None => out.push(draft),
                    }
                }
            }
        }
        // `entferne X aus Y` deletes nothing, also where nothing of X is in Y.
        if taking {
            out.retain(|draft| {
                let mut steps = draft.steps[before.steps.len()..].iter();
                !steps.any(|step| step.action == "object.discard")
            });
        }
        out.sort_by_key(|draft| core::cmp::Reverse(draft.rank));
        out.truncate(KEPT);
        out
    }

    /// One reading of a pattern; several if names are ambiguous.
    fn build(
        &self,
        pattern: &Pattern,
        alignment: &Alignment,
        words: &[Token],
        before: &Draft,
    ) -> Vec<Draft> {
        let action = &self.world.catalogue.actions[pattern.action];
        let covered = words.len() as u32;
        let progress = alignment.literals * 8 + covered;
        let mut base = before.clone();
        // Inflected words cost 1 and are no reason to doubt.
        let errors = (alignment.cost / 7 * 7) as i32;
        base.lower(errors, alignment.cost as i32);
        // The more a phrase explains, the less is guessed.
        base.rank += 4 * alignment.literals as i32;
        if pattern.is_bare() {
            base.rank -= 15;
        }
        let mut partial = alloc::vec![(base, Vec::<Property>::new())];
        // Objects that were those in the collection said after them.
        let mut within: Option<Within> = None;
        for bind in &alignment.binds {
            let slot = &words[bind.from..bind.to];
            let Some(parameter) = bind.parameter.map(|index| &action.parameters[index]) else {
                partial = self.query(partial, pattern, slot, bind.mode == Mode::Strict);
                continue;
            };
            // `füge der Sammlung X die Bilder hinzu`: X is one collection,
            // never `alles außer …`.
            let recipient = !parameter.many
                && parameter.kinds.iter().any(|kind| kind == COLLECTION)
                && alignment.binds.iter().any(|next| next.from == bind.to);
            if recipient && sets::first_marker(slot).is_some() {
                return Vec::new();
            }
            let mut next = Vec::new();
            let source = within.clone().filter(|within| within.slot == bind.from);
            for (draft, arguments) in partial {
                // `alle Notizen` aus `Arbeit`: those in Arbeit are meant.
                // `aus X`, `out of X`.
                // `…, die alt sind, aus Arbeit`: the comma was skipped.
                let at = bind.to + usize::from(words.get(bind.to).is_some_and(|w| w.is(",")));
                let link = match words.get(at) {
                    Some(word) if word.is("out") => 2,
                    _ => 1,
                };
                let following = alignment.binds.iter().find(|next| next.from == at + link);
                let wider = following.filter(|next| {
                    let of = next.parameter.map(|index| &action.parameters[index]);
                    words[at].is_any(&["aus", "von", "from", "out"])
                        && of.is_some_and(|of| of.kinds.iter().any(|kind| kind == COLLECTION))
                });
                let own = || self.fill_slot(&draft, action, bind, slot, words, pattern.is_bare());
                let result = match wider {
                    // `A und B aus Y`: each of them in Y. `die Bilder in X aus
                    // Y`: those in both.
                    Some(next) if parameter.many && self.each(slot).is_some() => {
                        let each = self.each(slot).unwrap_or_default();
                        let place = &words[next.from..next.to];
                        self.collection(place).and_then(|place| {
                            self.inside.set(Some(place));
                            let found = self.each_of(&draft, &each, |draft, part| {
                                self.fill_slot(draft, action, bind, part, words, false)
                            });
                            self.inside.set(None);
                            found
                        })
                    }
                    Some(next) if parameter.many => {
                        let mut whole = words[bind.from..next.to].to_vec();
                        if link == 2 {
                            whole[at - bind.from].norm = "from".into();
                            whole.remove(at - bind.from + 1);
                        }
                        // `alle Notizen außer X aus Y`: those in Y, but not X.
                        let cut = sets::behind_noun(slot);
                        if cut < slot.len() {
                            whole[cut..].rotate_left(slot.len() - cut);
                        }
                        let linked = cut.min(at - bind.from);
                        let whole = &whole[..];
                        // Without the collection it would be about all objects,
                        // whether none, one or many are in it.
                        // `die Notiz aus Rezepte` is one of those in it, not
                        // the one in view.
                        let noun = self.is_noun(slot) && !self.in_view(whole);
                        let choice = noun || self.is_choice(slot);
                        let fill =
                            |whole| self.fill_slot(&draft, action, bind, whole, words, false);
                        let mut filled = fill(whole);
                        // `alle Notizen von Arbeit`, unlike those `von gestern`.
                        if choice
                            && words[at].is("von")
                            && let Err(Some(Misunderstanding::Object(Missing::Name { .. }))) =
                                filled
                        {
                            let mut whole = whole.to_vec();
                            whole[linked].norm = "aus".into();
                            filled = fill(&whole);
                        }
                        if let Some(source) = next.parameter
                            && filled.is_ok()
                            && choice
                        {
                            within = Some(Within {
                                objects: parameter.name.clone(),
                                slot: next.from,
                                source: action.parameters[source].name.clone(),
                            });
                        }
                        match filled {
                            Ok(found)
                                if choice
                                    || !found.is_empty()
                                        && found
                                            .iter()
                                            .all(|(_, value)| matches!(value, Value::List(_))) =>
                            {
                                Ok(found)
                            }
                            Err(trouble) if choice => Err(trouble),
                            _ => own(),
                        }
                    }
                    _ => own(),
                };
                match result {
                    Ok(found) => {
                        for (draft, value) in found {
                            // Not those of one `Doppelt` out of the other.
                            if let Some(within) = &source
                                && !self.all_within(&arguments, &within.objects, &value)
                            {
                                continue;
                            }
                            let mut arguments = arguments.clone();
                            arguments.push(Property {
                                name: parameter.name.clone(),
                                value,
                            });
                            next.push((draft, arguments));
                        }
                    }
                    // `mach das Licht aus` is no name that is not there.
                    Err(Some(_)) if pattern.is_bare() && words.len() > 3 => {}
                    Err(Some(trouble)) => {
                        // All of the condition was understood: that nothing
                        // fits it says more than what another reading missed.
                        // Not in a phrase that lacks what else the action needs:
                        // there `zu Archiv` was read as part of the description.
                        let fits_none = trouble == Misunderstanding::Object(Missing::Nothing)
                            && sets::first_marker(slot).is_some()
                            && complete(action, pattern, alignment);
                        // `add coffee to my list` misses the list, not an
                        // object called `coffee`: where any words can be
                        // written, what is not there is where to write them.
                        let written = action
                            .parameters
                            .iter()
                            .any(|p| p.r#type == ValueType::Text && p.choices.is_empty());
                        let nowhere = matches!(
                            &trouble,
                            Misunderstanding::Object(Missing::Name { text, .. })
                                if self
                                    .world
                                    .index
                                    .find(text, |entry| !entry.is_internal())
                                    .first()
                                    .is_none_or(|found| found.score < 90)
                        );
                        let bonus = u32::from(written && nowhere);
                        self.note(progress + bonus + if fits_none { 2000 } else { 0 }, trouble);
                    }
                    Err(None) => {}
                }
            }
            next.truncate(KEPT);
            partial = next;
            if partial.is_empty() {
                return Vec::new();
            }
        }
        let mut out = Vec::new();
        'readings: for (draft, mut arguments) in partial {
            for (parameter, text) in &pattern.constants {
                let parameter = &action.parameters[*parameter];
                let value = match parameter.r#type {
                    ValueType::Object => match self.all_in_recovery(parameter, text) {
                        Some(value) => Some(value),
                        None => {
                            let nothing = Misunderstanding::Object(Missing::Nothing);
                            self.note(progress + 4, nothing);
                            continue 'readings;
                        }
                    },
                    _ => constant(parameter, text),
                };
                if let Some(value) = value {
                    arguments.push(Property {
                        name: parameter.name.clone(),
                        value,
                    });
                }
            }
            // `aus A` is a slot of its own when something is taken out of A.
            let placed = arguments.iter().any(|argument| {
                action.parameters.iter().any(|parameter| {
                    parameter.name == argument.name
                        && parameter.kinds.iter().any(|kind| kind == COLLECTION)
                })
            });
            let within = within.as_ref();
            if let Some(mut draft) = self.complete(draft, pattern, (arguments, within), progress) {
                draft.scoped |= placed;
                out.push(draft);
            }
        }
        out
    }

    /// `{object=recovery}`: everything in Recovery.
    fn all_in_recovery(&self, parameter: &Parameter, text: &str) -> Option<Value> {
        let all: Vec<ObjectId> = self
            .world
            .index
            .entries()
            .iter()
            // As the button does: closed contexts are things like others.
            .filter(|entry| entry.recovery && (!entry.is_internal() || entry.kind == CONTEXT))
            .map(|entry| entry.id)
            .take(crate::reference::MAX_OBJECTS)
            .collect();
        (text == "recovery" && parameter.many && !all.is_empty())
            .then(|| value_of(&Target::Objects(all)))
    }

    /// Adds what is not said but clear, and turns it into steps.
    fn complete(
        &self,
        mut draft: Draft,
        pattern: &Pattern,
        (mut arguments, within): (Vec<Property>, Option<&Within>),
        progress: u32,
    ) -> Option<Draft> {
        let action = &self.world.catalogue.actions[pattern.action];
        // `lösche` alone does not say that the object in view is meant.
        let wordless = !pattern
            .elements
            .iter()
            .any(|element| matches!(element, Element::Slot { .. } | Element::Query { .. }));
        if let Some((id, name, value)) = self.goal.given.and_then(|g| g.argument.as_ref())
            && *id == action.id
            && !arguments.iter().any(|a| a.name == *name)
        {
            arguments.push(Property {
                name: name.clone(),
                value: value.clone(),
            });
        }
        for parameter in &action.parameters {
            if !parameter.required || arguments.iter().any(|a| a.name == parameter.name) {
                continue;
            }
            let implied = match parameter.r#type {
                ValueType::Object if !wordless || draft.last.is_some() => {
                    self.implied(parameter, &draft)
                }
                _ => None,
            };
            let Some(target) = implied else {
                let missing = Misunderstanding::Argument {
                    action: action.id.clone(),
                    label: parameter.label.clone(),
                };
                self.note(progress + 4, missing);
                return None;
            };
            draft.lower(10, 10);
            arguments.push(Property {
                name: parameter.name.clone(),
                value: value_of(&target),
            });
        }
        // `alle Notizen mit alt außer Einkauf` tags no text `alt außer Einkauf`.
        if let Some(part) = &draft.swallowed
            && !draft.sets.is_empty()
        {
            let condition = Missing::Condition(part.clone());
            self.note(progress + 4, Misunderstanding::Object(condition));
            return None;
        }
        // `alles außer den Bildern nach Archiv`: the place a set goes to is
        // not part of it.
        let places: Vec<ObjectId> = action
            .parameters
            .iter()
            .filter(|p| !p.many && p.kinds.iter().any(|kind| kind == COLLECTION))
            .filter_map(|p| arguments.iter().find(|a| a.name == p.name))
            .filter_map(|argument| match argument.value {
                Value::Object(id) => Some(id),
                _ => None,
            })
            .collect();
        for argument in &mut arguments {
            if !matches!(argument.value, Value::List(_)) {
                continue;
            }
            let mut objects = Vec::new();
            objects_in(&argument.value, &mut objects);
            let within = |set: &Vec<ObjectId>| objects.iter().all(|id| set.contains(id));
            let described =
                draft.sets.iter().any(|(set, _)| within(set)) || draft.unions.iter().any(within);
            if described && objects.iter().any(|id| places.contains(id)) {
                objects.retain(|id| !places.contains(id));
                if objects.is_empty() {
                    return None;
                }
                argument.value = value_of(&Target::Objects(objects));
            }
        }
        // A thing is not put into itself.
        let mut seen = Vec::new();
        for argument in &arguments {
            let mut objects = Vec::new();
            objects_in(&argument.value, &mut objects);
            if objects.iter().any(|id| seen.contains(id)) {
                return None;
            }
            seen.extend(objects);
        }
        // An action for one object is repeated for several.
        let several = action.parameters.iter().find_map(|parameter| {
            let argument = arguments.iter().find(|a| a.name == parameter.name)?;
            match &argument.value {
                Value::List(items) if !parameter.many => Some((parameter, items.clone())),
                _ => None,
            }
        });
        // In the order of the descriptor, whatever the order in the goal.
        let position = |name: &str| action.parameters.iter().position(|p| p.name == name);
        arguments.sort_by_key(|argument| position(&argument.name));
        let returns = action.returns == ValueType::Object;
        let subject = action
            .parameters
            .iter()
            .filter(|parameter| parameter.r#type == ValueType::Object)
            .find_map(|parameter| arguments.iter().find(|a| a.name == parameter.name))
            .map(|argument| argument.value.clone());
        let calls = match several {
            None => alloc::vec![arguments],
            Some((parameter, items)) => {
                if items.len() > MAX_REPEATS {
                    self.note(progress + 4, Misunderstanding::TooMany(items.len()));
                    return None;
                }
                items
                    .into_iter()
                    .map(|item| {
                        let mut arguments = arguments.clone();
                        for argument in &mut arguments {
                            if argument.name == parameter.name {
                                argument.value = item.clone();
                            }
                        }
                        // Out of each collection only what is in it.
                        if let Some(within) = within.filter(|w| w.source == parameter.name)
                            && let Value::Object(collection) = &item
                        {
                            for argument in &mut arguments {
                                if argument.name == within.objects {
                                    argument.value = self.members(&argument.value, *collection);
                                }
                            }
                        }
                        arguments
                    })
                    .filter(|arguments| {
                        let empty = |a: &Property| a.value == Value::List(Vec::new());
                        !arguments.iter().any(empty)
                    })
                    .collect()
            }
        };
        for arguments in calls {
            if draft.steps.len() >= MAX_STEPS {
                return None;
            }
            let named = arguments.iter().find_map(|argument| match &argument.value {
                Value::Text(text) => Some(key(text)),
                _ => None,
            });
            draft.steps.push(Step {
                action: action.id.clone(),
                arguments,
                description: String::new(),
                effect: action.effect,
            });
            if returns {
                let number = draft.steps.len() as u8;
                let kind = self
                    .world
                    .catalogue
                    .made_by(&action.id)
                    .map(ToString::to_string);
                if let Some(name) = named {
                    draft.made.push((name, kind.clone(), number));
                }
                draft.last = Some(Target::Step(number, kind));
            }
        }
        if !returns && let Some(subject) = subject {
            draft.last = target_of(&subject, &draft);
        }
        Some(draft)
    }

    /// The object a goal means without naming it.
    fn implied(&self, parameter: &Parameter, draft: &Draft) -> Option<Target> {
        let fits = |kind: &str| {
            parameter.kinds.is_empty()
                || parameter
                    .kinds
                    .iter()
                    .any(|pattern| synordel_action_kit::kind_matches(pattern, kind))
        };
        let index = self.world.index;
        match &draft.last {
            Some(Target::Step(_, Some(kind))) if fits(kind) => return draft.last.clone(),
            Some(Target::Step(_, None)) if !parameter.kinds.iter().any(|k| k == COLLECTION) => {
                return draft.last.clone();
            }
            Some(Target::Objects(all)) if !all.is_empty() => {
                let good = |id: &ObjectId| index.get(*id).is_some_and(|entry| fits(&entry.kind));
                if all.iter().all(good) {
                    return draft.last.clone();
                }
            }
            _ => {}
        }
        let focus = index.get(self.goal.focus?)?;
        fits(&focus.kind).then(|| Target::Objects(alloc::vec![focus.id]))
    }

    /// `die Notiz`: an article and the word for a kind.
    fn is_noun(&self, slot: &[Token]) -> bool {
        match trimmed(slot) {
            [article, noun] => {
                article.is_any(crate::reference::ARTICLES)
                    && matches!(crate::reference::kind_word(noun), Some((_, false)))
            }
            _ => false,
        }
    }

    /// Whether the object in view is one of those the words describe, so that
    /// `die Notiz aus …` means it.
    fn in_view(&self, words: &[Token]) -> bool {
        let Some(focus) = self.goal.focus else {
            return false;
        };
        let scope = self.scope(None, &|_| None, false);
        crate::reference::describe(self.goal.text, trimmed(words), &scope).is_ok_and(|filter| {
            filter
                .places()
                .any(|place| self.world.index.contains(place, focus))
                && filter
                    .kind
                    .zip(self.world.index.get(focus))
                    .is_none_or(|(kind, entry)| {
                        synordel_action_kit::kind_matches(kind, &entry.kind)
                    })
        })
    }

    /// The parts of `die Bilder und die drei größten Notizen`, if the words
    /// are such a list and not one description.
    fn parts<'t>(&self, slot: &'t [Token]) -> Option<Vec<&'t [Token]>> {
        if self.is_choice(slot) {
            return None;
        }
        let scope = self.scope(None, &|_| None, true);
        let want = Want {
            kinds: &[],
            recovery: Some(false),
        };
        crate::reference::parts(self.goal.text, slot, &want, &scope)
    }

    /// What has to be read on its own where a collection is said behind it.
    fn each<'t>(&self, slot: &'t [Token]) -> Option<Vec<&'t [Token]>> {
        let scope = self.scope(None, &|_| None, true);
        let placed = crate::reference::describe(self.goal.text, trimmed(slot), &scope)
            .is_ok_and(|filter| filter.places().next().is_some());
        match placed {
            true => Some(alloc::vec![slot]),
            false => self.parts(slot),
        }
    }

    /// The one collection these words name.
    fn collection(&self, words: &[Token]) -> Result<ObjectId, Option<Misunderstanding>> {
        let kinds = [COLLECTION.to_string()];
        let want = Want {
            kinds: &kinds,
            recovery: Some(false),
        };
        let scope = self.scope(None, &|_| None, true);
        let found = resolve(self.goal.text, words, &want, &scope);
        match found.as_deref() {
            Ok(
                [
                    Found {
                        target: Target::Objects(all),
                        score: 95..,
                        ..
                    },
                ],
            ) if all.len() == 1 => Ok(all[0]),
            _ => {
                let name = raw(self.goal.text, words);
                let missing = Missing::Collection(name);
                Err(Some(Misunderstanding::Object(missing)))
            }
        }
    }

    /// The objects of all parts. A part that fits nothing adds nothing.
    fn each_of(
        &self,
        draft: &Draft,
        parts: &[&[Token]],
        fill: impl Fn(&Draft, &[Token]) -> Result<Vec<(Draft, Value)>, Option<Misunderstanding>>,
    ) -> Result<Vec<(Draft, Value)>, Option<Misunderstanding>> {
        let nothing = Misunderstanding::Object(Missing::Nothing);
        let mut draft = draft.clone();
        // Several parts are no more doubtful than the worst of them, as one
        // description of them all is.
        let (rank, mut worst) = (draft.rank, 0);
        let mut all = Vec::new();
        for part in parts {
            match fill(&draft, part) {
                Ok(found) => {
                    // Several meanings of one part: nobody knows which.
                    let Ok([(next, value)]) = <[_; 1]>::try_from(found) else {
                        let part = raw(self.goal.text, part);
                        return Err(Some(Misunderstanding::Object(Missing::Several(part))));
                    };
                    worst = worst.max(draft.rank - next.rank);
                    draft = next;
                    let mut own = Vec::new();
                    objects_in(&value, &mut own);
                    own.retain(|id| !all.contains(id));
                    all.extend(own);
                }
                Err(Some(trouble)) if trouble == nothing => {}
                Err(trouble) => return Err(trouble),
            }
        }
        if all.is_empty() {
            return Err(Some(nothing));
        }
        draft.rank = rank - worst;
        draft.unions.push(all.clone());
        Ok(alloc::vec![(draft, value_of(&Target::Objects(all)))])
    }

    fn members(&self, value: &Value, collection: ObjectId) -> Value {
        let mut all = Vec::new();
        objects_in(value, &mut all);
        all.retain(|id| self.world.index.contains(collection, *id));
        match all.as_slice() {
            [one] => Value::Object(*one),
            all => Value::List(all.iter().map(|id| Value::Object(*id)).collect()),
        }
    }

    /// Whether every object of the argument `objects` is in one of the
    /// collections of `value`.
    fn all_within(&self, arguments: &[Property], objects: &str, value: &Value) -> bool {
        let mut places = Vec::new();
        objects_in(value, &mut places);
        let mut all = Vec::new();
        for argument in arguments.iter().filter(|a| a.name == objects) {
            objects_in(&argument.value, &mut all);
        }
        let index = self.world.index;
        all.iter()
            .all(|id| places.iter().any(|place| index.contains(*place, *id)))
    }

    fn scope<'s>(
        &'s self,
        last: Option<&'s Target>,
        search: &'s dyn Fn(&str) -> Option<Vec<ObjectId>>,
        changes: bool,
    ) -> Scope<'s> {
        Scope {
            index: self.world.index,
            clock: self.clock,
            focus: self.goal.focus,
            last,
            search,
            changes,
            inside: self.inside.get(),
            bound: crate::dialogue::bound(self.goal),
        }
    }

    fn is_choice(&self, slot: &[Token]) -> bool {
        let scope = Scope {
            index: self.world.index,
            clock: self.clock,
            focus: None,
            last: None,
            search: &|_| None,
            changes: true,
            inside: None,
            bound: crate::dialogue::bound(self.goal),
        };
        crate::reference::is_choice(self.goal.text, slot, &scope)
    }

    /// Values for one slot. `Err(None)`: does not fit, and that says nothing.
    fn fill_slot(
        &self,
        draft: &Draft,
        action: &ActionDescriptor,
        bind: &Bind,
        slot: &[Token],
        words: &[Token],
        bare: bool,
    ) -> Result<Vec<(Draft, Value)>, Option<Misunderstanding>> {
        let index = bind.parameter.ok_or(None)?;
        let parameter = &action.parameters[index];
        let one = |draft: Draft, value| Ok(alloc::vec![(draft, value)]);
        let mut draft = draft.clone();
        if !parameter.choices.is_empty() {
            if let Some((value, errors)) = choose(parameter, slot) {
                if bare && errors > 0 {
                    return Err(None);
                }
                draft.lower(errors as i32 * 7, errors as i32 * 7);
                return one(draft, value);
            }
            // `die Konsole und den Monitor`
            let parts: Vec<&[Token]> = slot
                .split(|token| token.is_any(&["und", "and", ","]))
                .filter(|part| !part.is_empty())
                .collect();
            if parts.len() < 2 || bare {
                return Err(None);
            }
            let mut values = Vec::new();
            for part in parts {
                let (value, errors) = choose(parameter, part).ok_or(None)?;
                draft.lower(errors as i32 * 7, errors as i32 * 7);
                if !values.contains(&value) {
                    values.push(value);
                }
            }
            return one(draft, Value::List(values));
        }
        match parameter.r#type {
            ValueType::Object => {
                let changes = action.effect != Effect::Observe;
                self.object_slot(&draft, (parameter, changes), bind.mode, slot, bare)
            }
            ValueType::Text | ValueType::None => {
                if bind.mode == Mode::Dictation {
                    let first = &words[bind.from];
                    let text = self.dictated(first);
                    if text.is_empty() || first.is(":") {
                        return Err(None);
                    }
                    return one(draft, Value::Text(text));
                }
                let slot = trimmed(slot);
                if slot.is_empty() || slot[0].is(":") {
                    return Err(None);
                }
                let quoted = slot.iter().any(|token| token.kind == Kind::Quoted);
                if parameter.name == "name" && !(quoted && slot.len() == 1) {
                    // `a folder for my papers` says what for, not its name.
                    if slot.len() > 1 && slot[0].is_any(&["for", "about", "with", "mit", "fuer"]) {
                        return Err(Some(Misunderstanding::Argument {
                            action: action.id.clone(),
                            label: parameter.label.clone(),
                        }));
                    }
                    // `"Regeln" in Verein and add …` is no name.
                    if quoted || slot.len() > 6 {
                        return Err(None);
                    }
                }
                if !(quoted && slot.len() == 1) {
                    // Long free texts are more likely to hide something.
                    let mut cost = 2 * slot.len().min(12) as i32;
                    for token in slot {
                        if token.is_any(&["und", "and", "dann", "then", "danach"]) {
                            cost += 14;
                        } else if token.is_any(&[",", ";", ":"]) {
                            cost += 4;
                        } else if token.kind == Kind::Quoted {
                            cost += 12;
                        }
                    }
                    draft.rank -= cost;
                }
                // `write in it not the …` does not say to write that.
                if !quoted
                    && slot.len() > 1
                    && (slot[0].is_any(&["nicht", "not"])
                        || slot[0].is_any(&["auch", "also"]) && slot[1].is_any(&["nicht", "not"]))
                {
                    return Err(None);
                }
                if !(quoted && slot.len() == 1) && sets::first_marker(slot).is_some() {
                    draft.swallowed = Some(raw(self.goal.text, slot));
                }
                if let [first, .., last] = slot {
                    let article = first.is_any(crate::reference::ARTICLES);
                    draft.described |= (article || first.is_any(&["alle", "all"]))
                        && crate::reference::kind_word(last).is_some();
                }
                one(draft, Value::Text(raw(self.goal.text, slot)))
            }
            ValueType::Int => {
                let [token] = slot else { return Err(None) };
                let digits = token.norm.trim_end_matches(['%', '.']);
                let value = digits.parse().ok().or_else(|| number(token)).ok_or(None)?;
                one(draft, Value::Int(value))
            }
            ValueType::Float => {
                let [token] = slot else { return Err(None) };
                let value: f64 = token.norm.replace(',', ".").parse().map_err(|_| None)?;
                one(draft, Value::Float(value))
            }
            ValueType::Time => {
                let (range, length) = parse(slot, &self.clock).ok_or(None)?;
                if length != slot.len() {
                    return Err(None);
                }
                // `von gestern`: how it was when that day had ended.
                let time = range.to.or(range.from).ok_or(None)?;
                one(draft, Value::Time(time.min(self.goal.now)))
            }
            ValueType::Bool => {
                let [token] = slot else { return Err(None) };
                let value = switch(&token.norm).ok_or(None)?;
                one(draft, Value::Bool(value))
            }
            ValueType::Bytes | ValueType::List => Err(None),
        }
    }

    /// Everything from this token to the end of the goal.
    fn dictated(&self, first: &Token) -> String {
        let text = self.goal.text;
        if first.kind == Kind::Quoted && first.end + 4 >= text.trim_end().len() {
            return text[first.start..first.end].trim().into();
        }
        let start = match first.kind {
            Kind::Quoted => text[..first.start]
                .char_indices()
                .next_back()
                .map_or(0, |c| c.0),
            _ => first.start,
        };
        text[start..].trim().into()
    }

    fn object_slot(
        &self,
        draft: &Draft,
        (parameter, changes): (&Parameter, bool),
        mode: Mode,
        slot: &[Token],
        bare: bool,
    ) -> Result<Vec<(Draft, Value)>, Option<Misunderstanding>> {
        let want = Want {
            kinds: &parameter.kinds,
            recovery: match mode {
                Mode::Recovery => Some(true),
                Mode::Anywhere => None,
                _ => Some(false),
            },
        };
        // Something this very plan makes.
        let own = key(&raw(self.goal.text, without_kind(slot)));
        if let Some((_, kind, step)) = draft.made.iter().rev().find(|made| made.0 == own) {
            let wants_collection = parameter.kinds.iter().any(|k| k == COLLECTION);
            if wants_collection == (kind.as_deref() == Some(COLLECTION))
                || parameter.kinds.is_empty()
            {
                let target = Target::Step(*step, kind.clone());
                return Ok(alloc::vec![(draft.clone(), value_of(&target))]);
            }
        }
        let search = |text: &str| {
            let wanted = Search {
                text: text.into(),
                whole: changes,
            };
            self.world.searches.get(&wanted).cloned()
        };
        let scope = Scope {
            index: self.world.index,
            clock: self.clock,
            focus: self.goal.focus,
            last: draft.last.as_ref(),
            search: &search,
            changes,
            inside: self.inside.get(),
            bound: crate::dialogue::bound(self.goal),
        };
        let found = resolve(self.goal.text, slot, &want, &scope);
        let placed = |words: &[Token]| {
            crate::reference::describe(self.goal.text, trimmed(words), &scope)
                .is_ok_and(|filter| filter.collection.is_some())
        };
        // In a list, `alle Notizen in A und C`, any item may say it.
        let scoped = crate::reference::says_where(slot)
            || placed(slot)
            || slot
                .split(|token| token.is_any(JOINTS))
                .any(|item| !item.is_empty() && placed(item));
        let marked = sets::first_marker(slot).is_some();
        // A condition that is not understood is never the name of a new thing.
        let creator = Some(parameter.creator.as_str())
            .filter(|creator| !creator.is_empty() && mode != Mode::Existing && !marked);
        let mut out = Vec::new();
        let mut trouble = None;
        match found {
            Ok(found) => {
                let others = found.len().saturating_sub(KEPT) as u32;
                for Found {
                    target,
                    score,
                    set,
                    guess,
                    filter,
                    parts,
                } in found
                {
                    if bare && (score < 84 || set) {
                        continue;
                    }
                    let mut draft = draft.clone();
                    draft.others = draft.others.max(others);
                    draft.scoped = scoped;
                    let doubt = (100 - score as i32) * 2 / 3;
                    draft.lower(doubt, doubt);
                    if guess {
                        // Nothing is wrong with the reading, but the user looks
                        // at the plan first.
                        draft.lower(GUESS, 0);
                    }
                    if set && !parameter.many {
                        draft.rank -= 25;
                    }
                    draft.conditional |= marked;
                    if let (Target::Objects(all), Some(filter)) = (&target, filter) {
                        draft.excluding |= !filter.without.is_empty();
                        draft.sets.push((all.clone(), filter));
                    }
                    if let (Target::Objects(all), false) = (&target, parts.is_empty()) {
                        draft.excluding |= parts.iter().any(|part| !part.without.is_empty());
                        draft.unions.push(all.clone());
                    }
                    out.push((draft, value_of(&target)));
                }
                let sure = out.iter().any(|(draft, _)| draft.confidence >= 95);
                if sure || creator.is_none() {
                    return Ok(out);
                }
            }
            Err(Trouble::Search(text)) => {
                self.search.replace(Some(Search {
                    text,
                    whole: changes,
                }));
                return Err(None);
            }
            Err(Trouble::Missing(missing)) => trouble = Some(Misunderstanding::Object(missing)),
        }
        if let Some(creator) = creator
            && let Some(draft) = self.create(draft, creator, slot, &trouble)
        {
            let step = draft.steps.len() as u8;
            let kind = parameter.kinds.first().cloned();
            out.push((draft, value_of(&Target::Step(step, kind))));
        }
        if out.is_empty() {
            return Err(trouble);
        }
        Ok(out)
    }

    /// Adds a step that makes the missing object.
    fn create(
        &self,
        draft: &Draft,
        creator: &str,
        slot: &[Token],
        trouble: &Option<Misunderstanding>,
    ) -> Option<Draft> {
        if let Some(Misunderstanding::Object(missing)) = trouble
            && !matches!(missing, Missing::Name { .. })
        {
            return None;
        }
        let name = without_kind(slot);
        let plain = !name.is_empty()
            && name.len() <= 5
            && name.iter().all(|token| token.kind != Kind::Mark)
            && !name.iter().any(|token| {
                token.is_any(JOINTS)
                    || token.is_any(&["in", "im", "nach", "zu", "to", "into", "von", "from"])
            });
        // `Verschiebe den Termin auf Freitag` is about something else.
        let named = slot
            .iter()
            .any(|token| crate::reference::kind_word(token).is_some());
        let time = parse(name, &self.clock).is_some_and(|(_, length)| length == name.len());
        let action = self.world.catalogue.find(creator)?;
        let parameter = action
            .parameters
            .iter()
            .find(|p| p.r#type == ValueType::Text)?;
        if !plain || time && !named || draft.steps.len() + 1 >= MAX_STEPS {
            return None;
        }
        let name = raw(self.goal.text, name);
        let mut draft = draft.clone();
        draft.rank -= 6;
        draft.steps.push(Step {
            action: creator.into(),
            arguments: alloc::vec![Property {
                name: parameter.name.clone(),
                value: Value::Text(name.clone()),
            }],
            description: String::new(),
            effect: self.world.catalogue.effect(creator),
        });
        let kind = self
            .world
            .catalogue
            .made_by(creator)
            .map(ToString::to_string);
        draft.made.push((key(&name), kind, draft.steps.len() as u8));
        Some(draft)
    }

    /// The objects of a description that a search cannot say; `None` if the
    /// contents have to be looked at first.
    fn found_for(&self, filter: &Filter) -> Option<Vec<ObjectId>> {
        let search = |text: &str| {
            let wanted = Search {
                text: text.into(),
                whole: false,
            };
            self.world.searches.get(&wanted).cloned()
        };
        let scope = self.scope(None, &search, false);
        let want = Want {
            kinds: &[],
            recovery: Some(filter.recovery == Some(true)),
        };
        match filter.objects(&scope, &want) {
            Ok(mut all) => {
                all.truncate(crate::reference::MAX_OBJECTS);
                Some(all)
            }
            Err(text) => {
                let wanted = Search { text, whole: false };
                self.search.replace(Some(wanted));
                None
            }
        }
    }

    /// Spreads a description over the parameters of a search.
    fn query(
        &self,
        partial: Vec<(Draft, Vec<Property>)>,
        pattern: &Pattern,
        slot: &[Token],
        strict: bool,
    ) -> Vec<(Draft, Vec<Property>)> {
        let action = &self.world.catalogue.actions[pattern.action];
        let mut out = Vec::new();
        for (mut draft, mut arguments) in partial {
            let search = |_: &str| None;
            let scope = Scope {
                index: self.world.index,
                clock: self.clock,
                focus: self.goal.focus,
                last: draft.last.as_ref(),
                search: &search,
                changes: false,
                inside: None,
                bound: crate::dialogue::bound(self.goal),
            };
            let slot = trimmed(slot);
            let mut add = |name: &str, value: Value| {
                let known = action.parameters.iter().any(|p| p.name == name);
                if known {
                    arguments.push(Property {
                        name: name.into(),
                        value,
                    });
                }
                known
            };
            let marked = sets::first_marker(slot).is_some();
            let mut filter = describe(self.goal.text, slot, &scope).ok();
            // `gestern` alone says enough where nothing else can be meant.
            if strict
                && filter.is_none()
                && let Some((range, length)) = parse(slot, &self.clock)
                && length == slot.len()
            {
                filter = Some(crate::reference::Filter {
                    range: Some(range),
                    ..Default::default()
                });
            }
            let good = match filter {
                Some(filter) if filter.is_more_than_a_search() => {
                    draft.conditional = true;
                    match self.found_for(&filter) {
                        Some(all) if !all.is_empty() => {
                            draft.sets.push((all.clone(), Box::new(filter)));
                            add("object", value_of(&Target::Objects(all)))
                        }
                        Some(_) => {
                            let nothing = Misunderstanding::Object(Missing::Nothing);
                            self.note(2000, nothing);
                            false
                        }
                        None => false,
                    }
                }
                Some(filter) => {
                    let mut good = !filter.loose;
                    if let Some(kind) = filter.kind {
                        good &= add("kind", Value::Text(kind.into()));
                    }
                    // One search for all words, wherever they are.
                    let words: Vec<String> =
                        [filter.text, filter.name].into_iter().flatten().collect();
                    if !words.is_empty() {
                        good &= !is_sentence(&tokens(&words.join(" ")).0, 5);
                        good &= add("text", Value::Text(words.join(" ")));
                    }
                    if let Some(collection) = filter.collection {
                        good &= add("collection", Value::Object(collection));
                    }
                    if let Some(tag) = filter.tag {
                        good &= add("tag", Value::Text(tag));
                    }
                    if let Some(range) = filter.range {
                        if let Some(from) = range.from {
                            good &= add("from", Value::Time(from));
                        }
                        if let Some(to) = range.to {
                            good &= add("to", Value::Time(to));
                        }
                    }
                    if filter.recovery == Some(true) {
                        good &= add("recovery", Value::Bool(true));
                    }
                    if let Some((count, order)) = filter.count {
                        good &= order == Order::Newest;
                        // `die neueste Notiz` is an object, no search.
                        if count == 1 {
                            draft.rank -= 10;
                        }
                        if count < crate::reference::MAX_OBJECTS {
                            good &= add("limit", Value::Int(count as i64));
                        }
                    }
                    good
                }
                None => {
                    if marked && !pattern.is_bare() {
                        let part = not_understood(self.goal.text, slot, &scope);
                        let condition = Missing::Condition(part);
                        self.note(1, Misunderstanding::Object(condition));
                        continue;
                    }
                    if strict || marked {
                        continue;
                    }
                    // `wo ist die Skizze`
                    let named = match slot {
                        [first, rest @ ..]
                            if first.is_any(crate::reference::ARTICLES) && !rest.is_empty() =>
                        {
                            rest
                        }
                        _ => slot,
                    };
                    // A search is for a few words. A whole sentence, or a
                    // description that was not understood, finds nothing, and
                    // “nothing found” reads like a lost object.
                    let kind = named.len() > 1
                        && named
                            .iter()
                            .any(|token| crate::reference::kind_word(token).is_some());
                    // `ideas for presents` is a description, too.
                    let linked = named.len() > 2
                        && named.iter().skip(1).any(|token| {
                            token.is_any(&["in", "im", "for", "fuer", "of", "von", "vom"])
                        });
                    if is_sentence(named, 4) || kind || linked {
                        continue;
                    }
                    let text = raw(self.goal.text, named);
                    draft.rank -= 6 + slot.len() as i32;
                    let words = slot.iter().any(|token| token.kind != Kind::Mark);
                    words && add("text", Value::Text(text))
                }
            };
            if good {
                out.push((draft, arguments));
            }
        }
        out
    }
}

/// Whether the phrase has a place for everything the action needs, but for
/// objects, which may be implied.
fn complete(action: &ActionDescriptor, pattern: &Pattern, alignment: &Alignment) -> bool {
    action
        .parameters
        .iter()
        .enumerate()
        .all(|(index, parameter)| {
            !parameter.required
                || parameter.r#type == ValueType::Object
                    && !parameter.kinds.iter().any(|k| k == COLLECTION)
                || alignment
                    .binds
                    .iter()
                    .any(|bind| bind.parameter == Some(index))
                || pattern.constants.iter().any(|(own, _)| *own == index)
        })
}

fn trimmed(mut slot: &[Token]) -> &[Token] {
    while let [first, rest @ ..] = slot
        && first.is_any(&[",", ";", "."])
    {
        slot = rest;
    }
    while let [rest @ .., last] = slot
        && last.is_any(&[",", ";", ".", "!", "?"])
    {
        slot = rest;
    }
    slot
}

/// `der Sammlung Zuhause` → `Zuhause`, `meine Arbeitssammlung` stays.
fn without_kind(slot: &[Token]) -> &[Token] {
    let mut slot = trimmed(slot);
    while let [first, rest @ ..] = slot
        && !rest.is_empty()
        && (first.is_any(&[
            "der", "die", "das", "den", "dem", "the", "a", "an", "eine", "einer", "einen", "meine",
            "meiner", "my", "neue", "neuen", "neuer", "new", "namens", "named", "called",
        ]) || crate::reference::kind_word(first).is_some())
    {
        slot = rest;
    }
    if let [rest @ .., last] = slot
        && !rest.is_empty()
        && last.is_any(&[
            "sammlung",
            "collection",
            "ordner",
            "folder",
            "notiz",
            "note",
        ])
    {
        slot = rest;
    }
    slot
}

/// The value whose label or words are these, with the typing errors.
fn choose(parameter: &Parameter, slot: &[Token]) -> Option<(Value, usize)> {
    let mut slot = trimmed(slot);
    while let [first, rest @ ..] = slot
        && !rest.is_empty()
        && first.is_any(&[
            "der", "die", "das", "den", "dem", "the", "eine", "einen", "ein", "a", "an",
        ])
    {
        slot = rest;
    }
    let mut said = String::new();
    for token in slot {
        if !said.is_empty() {
            said.push(' ');
        }
        said.push_str(&token.norm);
    }
    let said = said.trim_end_matches('%').trim();
    let names = |choice: &synordel_contracts::actions::ParameterChoice| {
        let mut names: Vec<String> = choice.words.iter().map(|word| fold(word)).collect();
        names.push(fold(&choice.label));
        match &choice.value {
            Value::Text(text) => names.push(fold(text)),
            Value::Int(number) => names.push(alloc::format!("{number}")),
            _ => {}
        }
        names
    };
    let equal = parameter
        .choices
        .iter()
        .find(|choice| names(choice).iter().any(|name| name == said));
    if let Some(choice) = equal {
        return Some((choice.value.clone(), 0));
    }
    // `Licht` is not `light`.
    let limit = if said.len() < 8 {
        0
    } else {
        tolerance(said.len())
    };
    parameter
        .choices
        .iter()
        .filter_map(|choice| {
            let best = names(choice)
                .iter()
                .filter_map(|name| typos(said, name, limit))
                .min()?;
            Some((choice.value.clone(), best))
        })
        .min_by_key(|(_, errors)| *errors)
}

fn switch(word: &str) -> Option<bool> {
    match word {
        "an" | "ein" | "ja" | "on" | "yes" | "true" | "aktiv" => Some(true),
        "aus" | "ab" | "nein" | "off" | "no" | "false" | "inaktiv" => Some(false),
        _ => None,
    }
}

/// Value a phrase gives, `{theme=dark}`.
fn constant(parameter: &Parameter, text: &str) -> Option<Value> {
    match parameter.r#type {
        ValueType::Text | ValueType::None => Some(Value::Text(text.into())),
        ValueType::Int => text.parse().ok().map(Value::Int),
        ValueType::Bool => switch(text).map(Value::Bool),
        ValueType::Float => text.parse().ok().map(Value::Float),
        _ => None,
    }
}

fn value_of(target: &Target) -> Value {
    match target {
        Target::Step(step, _) => Value::Object(result_of(*step)),
        Target::Objects(all) => match all.as_slice() {
            [one] => Value::Object(*one),
            all => Value::List(all.iter().map(|id| Value::Object(*id)).collect()),
        },
    }
}

fn target_of(value: &Value, draft: &Draft) -> Option<Target> {
    let mut all = Vec::new();
    objects_in(value, &mut all);
    if let [one] = all.as_slice()
        && let Some(step) = step_of(*one)
    {
        let made = draft.made.iter().find(|made| made.2 == step);
        return Some(Target::Step(step, made.and_then(|made| made.1.clone())));
    }
    (!all.is_empty()).then_some(Target::Objects(all))
}

pub(crate) fn objects_in(value: &Value, out: &mut Vec<ObjectId>) {
    match value {
        Value::Object(id) => out.push(*id),
        Value::List(items) => items.iter().for_each(|item| objects_in(item, out)),
        _ => {}
    }
}

/// The strongest effect of a plan.
pub fn strongest(steps: &[Step]) -> Effect {
    steps
        .iter()
        .map(|step| step.effect)
        .max()
        .unwrap_or(Effect::Observe)
}
