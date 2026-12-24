//! The rules: goals to plans, without any model. Every decision can be traced
//! to a phrase of an action and a name in the store.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_action_kit::{Names, fill, quote};
use synordel_contracts::actions::{ActionDescriptor, Effect, Parameter};
use synordel_contracts::common::{ObjectId, Property, Value, ValueType};
use synordel_contracts::intent::intent::Step;

use crate::catalogue::Catalogue;
use crate::index::COLLECTION;
use crate::moments::{Clock, number, parse};
use crate::phrase::{Alignment, Bind, Mode, Pattern};
use crate::reference::{Found, Missing, Scope, Target, Trouble, Want, describe, raw, resolve};
use crate::words::{FILLERS, Kind, SPOKEN, Token, fold, key, tokens, tolerance, typos};
use crate::{Goal, Misunderstanding, Proposal, Texts, World, calc, result_of, step_of};

/// Steps a plan may have.
pub const MAX_STEPS: usize = 24;
/// An action that takes one object is repeated for at most this many.
const MAX_REPEATS: usize = 8;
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
    Search(String),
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
}

impl Draft {
    fn start() -> Draft {
        Draft {
            steps: Vec::new(),
            confidence: 100,
            rank: 100,
            last: None,
            made: Vec::new(),
        }
    }

    fn lower(&mut self, confidence: i32, rank: i32) {
        self.confidence = self.confidence.min(100 - confidence);
        self.rank -= rank;
    }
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
    search: RefCell<Option<String>>,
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
    };
    let mut drafts = rules.follow(0, &Draft::start());
    if let Some(text) = rules.search.take() {
        return Reading::Search(text);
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
    if plans.is_empty() {
        return Reading::Not(rules.trouble.into_inner().1);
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
    describe_steps(&mut draft.steps, goal, world);
    let texts = Texts::new(goal.locale);
    let mut understanding = String::new();
    let count = draft.steps.len();
    for (index, step) in draft.steps.iter().enumerate() {
        if index == 0 {
            understanding.push_str(&step.description);
            continue;
        }
        understanding.push_str(if index + 1 == count {
            texts.and()
        } else {
            ", "
        });
        // `Create …, rename …`: a small letter where the language wants it.
        let mut chars = step.description.chars();
        if goal.locale.language == synordel_i18n::Language::English
            && let Some(first) = chars.next()
        {
            understanding.extend(first.to_lowercase());
        }
        understanding.push_str(chars.as_str());
    }
    Proposal {
        understanding,
        steps: draft.steps,
        confidence: draft.confidence.clamp(1, 100) as u32,
    }
}

/// Fills in `description` with the names of objects and of what earlier steps
/// make.
pub fn describe_steps(steps: &mut [Step], goal: &Goal<'_>, world: &World<'_>) {
    let made: Vec<Option<String>> = steps
        .iter()
        .map(|step| {
            step.arguments
                .iter()
                .find_map(|argument| match &argument.value {
                    Value::Text(text) => Some(text.clone()),
                    _ => None,
                })
        })
        .collect();
    let names = Known { made, goal, world };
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
        let (index, locale) = (self.world.index, self.goal.locale);
        let entry = index.get(id).filter(|entry| index.has_twin(entry))?;
        let texts = Texts::new(locale);
        let changed = texts.twin_changed(locale.date_time(entry.modified));
        let place = match entry.recovery {
            true => Some(texts.twin_recovery().into()),
            false => {
                let collection = index.collections_of(id).next();
                collection.map(|found| texts.twin_collection(quote(&found.name, locale)))
            }
        };
        Some(place.map_or(changed.clone(), |place| {
            alloc::format!("{place}, {changed}")
        }))
    }
}

impl Rules<'_> {
    fn note(&self, progress: u32, trouble: Misunderstanding) {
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
            out = self.match_all(&longer, before, false, true);
            out.iter_mut().for_each(|draft| draft.rank -= 12);
        }
        out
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
        for pattern in &self.world.catalogue.patterns {
            if pattern.is_bare() && !alone {
                continue;
            }
            let action = &self.world.catalogue.actions[pattern.action];
            for alignment in pattern.align(words, &reading) {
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
        for bind in &alignment.binds {
            let slot = &words[bind.from..bind.to];
            let Some(parameter) = bind.parameter.map(|index| &action.parameters[index]) else {
                partial = self.query(partial, pattern, slot, bind.mode == Mode::Strict);
                continue;
            };
            let mut next = Vec::new();
            for (draft, arguments) in partial {
                // `alle Notizen` aus `Arbeit`: those in Arbeit are meant.
                let following = alignment.binds.iter().find(|next| next.from == bind.to + 1);
                let wider = following.filter(|next| {
                    let of = next.parameter.map(|index| &action.parameters[index]);
                    words[bind.to].is_any(&["aus", "von", "from"])
                        && of.is_some_and(|of| of.kinds.iter().any(|kind| kind == COLLECTION))
                });
                let own = || self.fill_slot(&draft, action, bind, slot, words, pattern.is_bare());
                let result = match wider {
                    Some(next) if parameter.many => {
                        let whole = &words[bind.from..next.to];
                        // Without the collection it would be about all objects,
                        // whether none, one or many are in it.
                        let choice = self.is_choice(slot);
                        let fill =
                            |whole| self.fill_slot(&draft, action, bind, whole, words, false);
                        let mut filled = fill(whole);
                        // `alle Notizen von Arbeit`, unlike those `von gestern`.
                        if choice
                            && words[bind.to].is("von")
                            && let Err(Some(Misunderstanding::Object(Missing::Name { .. }))) =
                                filled
                        {
                            let mut whole = whole.to_vec();
                            whole[bind.to - bind.from].norm = "aus".into();
                            filled = fill(&whole);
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
                    Err(Some(trouble)) => self.note(progress, trouble),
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
            if let Some(draft) = self.complete(draft, pattern.action, arguments, progress) {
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
            .filter(|entry| entry.recovery && !entry.is_internal())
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
        action: usize,
        mut arguments: Vec<Property>,
        progress: u32,
    ) -> Option<Draft> {
        let action = &self.world.catalogue.actions[action];
        for parameter in &action.parameters {
            if !parameter.required || arguments.iter().any(|a| a.name == parameter.name) {
                continue;
            }
            let implied = match parameter.r#type {
                ValueType::Object => self.implied(parameter, &draft),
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
                        arguments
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

    fn is_choice(&self, slot: &[Token]) -> bool {
        let scope = Scope {
            index: self.world.index,
            clock: self.clock,
            focus: None,
            last: None,
            search: &|_| None,
            changes: true,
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
        let search = |text: &str| self.world.searches.get(text).cloned();
        let scope = Scope {
            index: self.world.index,
            clock: self.clock,
            focus: self.goal.focus,
            last: draft.last.as_ref(),
            search: &search,
            changes,
        };
        let found = resolve(self.goal.text, slot, &want, &scope);
        let creator = Some(parameter.creator.as_str())
            .filter(|creator| !creator.is_empty() && mode != Mode::Existing);
        let mut out = Vec::new();
        let mut trouble = None;
        match found {
            Ok(found) => {
                for Found {
                    target,
                    score,
                    set,
                    guess,
                } in found
                {
                    if bare && (score < 84 || set) {
                        continue;
                    }
                    let mut draft = draft.clone();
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
                    out.push((draft, value_of(&target)));
                }
                let sure = out.iter().any(|(draft, _)| draft.confidence >= 95);
                if sure || creator.is_none() {
                    return Ok(out);
                }
            }
            Err(Trouble::Search(text)) => {
                self.search.replace(Some(text));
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
                Some(filter) => {
                    let mut good = !filter.loose;
                    if let Some(kind) = filter.kind {
                        good &= add("kind", Value::Text(kind.into()));
                    }
                    // One search for all words, wherever they are.
                    let words: Vec<String> =
                        [filter.text, filter.name].into_iter().flatten().collect();
                    if !words.is_empty() {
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
                    if let Some((count, newest)) = filter.count {
                        good &= newest;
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
                    if strict {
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

fn objects_in(value: &Value, out: &mut Vec<ObjectId>) {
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
