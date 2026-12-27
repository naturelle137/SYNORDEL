//! Help while typing, and after a goal was not understood.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_action_kit::quote;
use synordel_contracts::actions::Effect;
use synordel_contracts::common::{Property, Value, ValueType};
use synordel_contracts::intent::intent::{Step, Suggestion};
use synordel_i18n::Language;

use crate::dialogue::Stale;
use crate::index::{CONTEXT, Entry};
use crate::phrase::{Element, Mode, Pattern, Progress};
use crate::reference::Missing;
use crate::rules::{Reading, read};
use crate::words::{Kind, Token, fold, is_sentence, key, tokens};
use crate::{Goal, Misunderstanding, Texts, World, calc};

/// Suggestions at once.
const MOST: usize = 8;
/// The action that opens an object, and the one that starts an application.
const OPEN: &str = "object.open";
const START: &str = "component.open";
const FIND: &str = "object.find";
/// What to begin with, the most useful first.
const BASICS: [&str; MOST] = [
    "object.create_note",
    FIND,
    "collection.create",
    "object.rename",
    "system.theme",
    "collection.add",
    "object.discard",
    "system.undo",
];
/// Questions about what can be said here, as `fold` writes them.
const HELP: &[&str] = &[
    "hilfe",
    "hilf mir",
    "was kannst du",
    "was kannst du alles",
    "was kannst du denn",
    "was kann ich sagen",
    "was kann ich tun",
    "was kann ich machen",
    "was kann ich hier tun",
    "was kann ich hier machen",
    "was geht",
    "was geht hier",
    "wie geht das",
    "wie geht das hier",
    "wie funktioniert das",
    "wie funktioniert das hier",
    "help",
    "help me",
    "what can you do",
    "what can i do",
    "what can i do here",
    "what can i say",
    "how does this work",
];

/// The word for a kind of object.
pub(crate) fn kind_name(texts: &Texts, kind: &str) -> String {
    match kind.split_once('/') {
        Some(("text", "note")) => texts.kind_note().into(),
        Some(("text", _)) => texts.kind_text().into(),
        Some(("image", _)) => texts.kind_image().into(),
        Some(("audio", _)) => texts.kind_audio().into(),
        Some(("video", _)) => texts.kind_video().into(),
        Some(("system", "collection")) => texts.kind_collection().into(),
        Some(("system", "context")) => texts.kind_context().into(),
        _ => texts.kind_object().into(),
    }
}

/// What Synordel cannot do yet, so that it says so instead of guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    LockScreen,
    Screenshot,
    Print,
    Mail,
    Browse,
    Reminder,
}

/// Words that begin one of the things above. `*` stands for any ending.
const UNAVAILABLE: &[(Unavailable, &[&[&str]])] = &[
    (
        Unavailable::LockScreen,
        &[
            &["sperr*", "bildschirm"],
            &["bildschirm", "sperr*"],
            &["sperr*", "rechner"],
            &["sperr*", "computer"],
            &["bildschirmsperre"],
            &["lock", "screen"],
            &["lock", "computer"],
        ],
    ),
    (
        Unavailable::Screenshot,
        &[
            &["screenshot*"],
            &["bildschirmfoto"],
            &["bildschirmaufnahme"],
            &["screen", "capture"],
            &["screen", "shot"],
        ],
    ),
    (
        Unavailable::Print,
        &[&["drucke*"], &["ausdruck*"], &["print"]],
    ),
    (
        Unavailable::Mail,
        &[
            &["email*"],
            &["e-mail*"],
            &["mail"],
            &["mails"],
            &["maile"],
            &["sms"],
            &["whatsapp"],
        ],
    ),
    (
        Unavailable::Browse,
        &[
            &["browser"],
            &["webseite"],
            &["website"],
            &["google*"],
            &["surf*"],
        ],
    ),
    (
        Unavailable::Reminder,
        &[
            &["erinner*"],
            &["remind*"],
            &["wecker"],
            &["timer"],
            &["alarm"],
        ],
    ),
];

/// Whether the goal asks for something that does not exist here.
pub(crate) fn unavailable(words: &[Token]) -> Option<Unavailable> {
    let has = |pattern: &str| {
        words.iter().any(|token| {
            token.kind == Kind::Word
                && match pattern.strip_suffix('*') {
                    Some(start) => token.norm.starts_with(start),
                    None => token.norm == pattern,
                }
        })
    };
    let found = UNAVAILABLE
        .iter()
        .find(|(_, ways)| ways.iter().any(|way| way.iter().all(|word| has(word))));
    found.map(|found| found.0)
}

struct Ranked {
    rank: i32,
    suggestion: Suggestion,
}

struct Advice<'a> {
    goal: &'a Goal<'a>,
    world: &'a World<'a>,
    texts: Texts,
    out: Vec<Ranked>,
    /// What the whole goal means already, if it is one step: nothing else says
    /// the same again.
    planned: Option<Step>,
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Icon for a kind of object.
pub(crate) fn icon(kind: &str) -> &'static str {
    match kind.split('/').next() {
        Some("text") => "note",
        Some("image") => "image",
        Some("audio") => "sound",
        Some("system") if kind == CONTEXT => "context",
        Some("system") => "collection",
        _ => "object",
    }
}

impl Advice<'_> {
    fn add(&mut self, rank: i32, title: String, detail: String, icon: &str, completion: String) {
        let same = |other: &Ranked| {
            other.suggestion.completion == completion || other.suggestion.title == title
        };
        if let Some(other) = self.out.iter_mut().find(|other| same(other)) {
            other.rank = other.rank.max(rank);
            return;
        }
        self.out.push(Ranked {
            rank,
            suggestion: Suggestion {
                title,
                detail,
                icon: icon.into(),
                completion,
            },
        });
    }

    fn finish(mut self) -> Vec<Suggestion> {
        self.out
            .sort_by_key(|ranked| core::cmp::Reverse(ranked.rank));
        self.out.truncate(MOST);
        self.out
            .into_iter()
            .map(|ranked| ranked.suggestion)
            .collect()
    }

    fn describe(&self, entry: &Entry) -> String {
        let time = self.goal.locale.relative(entry.modified, self.goal.now);
        alloc::format!("{} · {time}", kind_name(&self.texts, &entry.kind))
    }

    /// Whether the goal is this action with this value already.
    fn is_planned(&self, action: &str, value: &Value) -> bool {
        self.planned.as_ref().is_some_and(|step| {
            step.action == action && step.arguments.iter().any(|a| a.value == *value)
        })
    }

    /// Opening an object, if there is an action for it.
    fn open(&mut self, entry: &Entry, rank: i32) {
        if self.is_planned(OPEN, &Value::Object(entry.id)) {
            return;
        }
        if self.world.catalogue.find(OPEN).is_none() || entry.is_internal() || entry.recovery {
            return;
        }
        let name = quote_name(&entry.name, self.goal);
        self.add(
            rank,
            entry.name.clone(),
            self.describe(entry),
            icon(&entry.kind),
            self.texts.open(&name),
        );
    }

    /// The whole goal, if it makes sense already.
    fn complete(&mut self) {
        let words = self.goal.text.split_whitespace().count();
        if words > 24 {
            return;
        }
        let Reading::Plans(plans) = read(self.goal, self.world) else {
            return;
        };
        for (index, plan) in plans.into_iter().take(2).enumerate() {
            if plan.confidence < 60 {
                continue;
            }
            let icon = plan
                .steps
                .last()
                .and_then(|step| self.world.catalogue.find(&step.action))
                .map_or("action", |action| action.icon.as_str());
            let detail = match plan.max_effect() {
                Effect::Irreversible => self.texts.asks(),
                _ if plan.steps.len() > 1 => self.texts.asks(),
                _ => self.texts.runs(),
            };
            // One line can only stand for the plan that is tried first.
            if index > 0 {
                continue;
            }
            let step = match &plan.steps[..] {
                [step] => Some(step.clone()),
                _ => None,
            };
            let opened = step.as_ref().filter(|step| step.action == OPEN);
            let opened = opened.and_then(|step| match step.arguments[..] {
                [
                    Property {
                        value: Value::Object(id),
                        ..
                    },
                ] => self.world.index.get(id),
                _ => None,
            });
            // Which one it is says more than how to open it.
            let (detail, icon) = match opened {
                Some(entry) => (self.describe(entry), self::icon(&entry.kind)),
                None => (detail.into(), icon),
            };
            // Somebody who writes a name looks for it.
            let title = opened.filter(|entry| entry.key().starts_with(&key(self.goal.text)));
            let title = title.map_or_else(|| plan.understanding.clone(), |e| e.name.clone());
            self.planned = step;
            self.add(200, title, detail, icon, self.goal.text.trim().into());
        }
    }

    /// Text of the elements from `from` up to the next slot, and whether there
    /// is one.
    fn continuation(&self, pattern: &Pattern, from: usize) -> (String, bool) {
        let mut out = String::new();
        for element in &pattern.elements[from.min(pattern.elements.len())..] {
            match element {
                Element::Words { optional: true, .. } => {}
                Element::Words { any, .. } => {
                    let word = self.world.catalogue.vocabulary.written(any[0]);
                    if !out.is_empty() && word != ":" {
                        out.push(' ');
                    }
                    out.push_str(word);
                }
                _ => return (out, true),
            }
        }
        (out, false)
    }

    fn example(&self, pattern: &Pattern) -> String {
        let mut out = String::new();
        for element in &pattern.elements {
            let word: String = match element {
                Element::Words { optional: true, .. } => continue,
                Element::Words { any, .. } => {
                    self.world.catalogue.vocabulary.written(any[0]).into()
                }
                // With the name of what belongs there, `Füge ‹Objekt› hinzu`.
                Element::Slot { parameter, .. } => {
                    let action = &self.world.catalogue.actions[pattern.action];
                    alloc::format!("‹{}›", action.parameters[*parameter].label)
                }
                _ => "…".into(),
            };
            if !out.is_empty() && word != ":" {
                out.push(' ');
            }
            out.push_str(&word);
        }
        capital(&out)
    }

    /// Whether a phrase says everything its action needs.
    fn whole(&self, pattern: &Pattern) -> bool {
        let action = &self.world.catalogue.actions[pattern.action];
        action
            .parameters
            .iter()
            .enumerate()
            .all(|(index, parameter)| {
                !parameter.required
                || pattern.constants.iter().any(|(given, _)| *given == index)
                || pattern.elements.iter().any(|element| {
                    matches!(element, Element::Slot { parameter, .. } if *parameter == index)
                })
            })
    }

    /// Whether to show a pattern in the user's language.
    fn speaks(&self, pattern: &Pattern) -> bool {
        pattern
            .language
            .is_none_or(|language| language == self.goal.locale.language)
    }

    /// Actions whose phrases begin like the goal.
    fn actions(&mut self, words: &[Token]) {
        let text = self.goal.text;
        let finished = text.ends_with(char::is_whitespace);
        let world = self.world;
        let reading = world.catalogue.vocabulary.read(words);
        let mut best: Vec<(usize, &Pattern, Progress, i32)> = Vec::new();
        for pattern in &world.catalogue.patterns {
            if pattern.is_bare() || !self.whole(pattern) {
                continue;
            }
            let Some(progress) = pattern.begin(words, &reading, &world.catalogue.vocabulary) else {
                continue;
            };
            // Every name could be the beginning of `… umbenennen`.
            let slot = !matches!(
                pattern.elements.get(progress.element),
                Some(Element::Words { .. }) | None
            );
            if progress.literals == 0 && (slot || !self.speaks(pattern)) {
                continue;
            }
            let rest = pattern.elements.len().saturating_sub(progress.element) as i32;
            let rank = 100 + 12 * progress.literals as i32
                - progress.cost as i32
                - 2 * rest
                - 6 * !self.speaks(pattern) as i32;
            match best.iter_mut().find(|other| other.0 == pattern.action) {
                Some(other) if other.3 >= rank => {}
                Some(other) => *other = (pattern.action, pattern, progress, rank),
                None => best.push((pattern.action, pattern, progress, rank)),
            }
        }
        best.sort_by_key(|found| core::cmp::Reverse(found.3));
        for (action, pattern, progress, rank) in best.into_iter().take(MOST) {
            let descriptor = &world.catalogue.actions[action];
            let element = pattern.elements.get(progress.element);
            let typed = words.get(progress.token);
            if let (Some(Element::Slot { parameter, mode }), Some(first)) = (element, typed) {
                // Names of objects and values that begin like this.
                let parameter = &descriptor.parameters[*parameter];
                let head = text[..start_of(text, first)].trim_end();
                let said = text[first.start..].trim();
                let (after, more) = self.continuation(pattern, progress.element + 1);
                let finish = |name: &str| {
                    let mut out = alloc::format!("{head} {name}");
                    if !after.is_empty() {
                        out.push(' ');
                        out.push_str(&after);
                    }
                    if more {
                        out.push(' ');
                    }
                    out.trim_start().to_string()
                };
                if !parameter.choices.is_empty() {
                    let said = fold(said);
                    for choice in &parameter.choices {
                        if fold(&choice.label).starts_with(&said)
                            && !self.is_planned(&descriptor.id, &choice.value)
                        {
                            let title = alloc::format!("{}: {}", descriptor.label, choice.label);
                            let completion = finish(&choice.label);
                            self.add(
                                rank + 20,
                                title,
                                String::new(),
                                &descriptor.icon,
                                completion,
                            );
                        }
                    }
                } else if parameter.r#type == ValueType::Object {
                    let kinds = &parameter.kinds;
                    let found = world.index.find(said, |entry| {
                        entry.is_meant(kinds)
                            && match mode {
                                Mode::Recovery => entry.recovery,
                                Mode::Anywhere => true,
                                _ => !entry.recovery,
                            }
                            && (kinds.is_empty()
                                || kinds
                                    .iter()
                                    .any(|k| synordel_action_kit::kind_matches(k, &entry.kind)))
                    });
                    for (place, found) in found.iter().take(4).enumerate() {
                        let entry = &world.index.entries()[found.entry];
                        if self.is_planned(&descriptor.id, &Value::Object(entry.id)) {
                            continue;
                        }
                        let name = quote_name(&entry.name, self.goal);
                        let title = alloc::format!("{}: {}", descriptor.label, entry.name);
                        let rank = rank + found.score as i32 / 5 - place as i32;
                        let detail = self.describe(entry);
                        self.add(rank, title, detail, icon(&entry.kind), finish(&name));
                    }
                }
                continue;
            }
            // A question that is complete needs no other words.
            let planned = self
                .planned
                .as_ref()
                .filter(|step| step.action == descriptor.id);
            if planned.is_some_and(|step| step.effect == Effect::Observe) {
                continue;
            }
            // The next words of the phrase.
            let head = match typed {
                Some(unfinished) => text[..unfinished.start].trim_end(),
                None => text.trim_end(),
            };
            let (after, more) = self.continuation(pattern, progress.element);
            if after.is_empty() && !more && typed.is_none() {
                continue;
            }
            let mut completion = alloc::format!("{head} {after}").trim().to_string();
            if head.is_empty() {
                completion = capital(&completion);
            }
            if more {
                completion.push(' ');
            }
            if completion.trim() == text.trim() && finished {
                continue;
            }
            let detail = self.example(pattern);
            self.add(
                rank,
                descriptor.label.clone(),
                detail,
                &descriptor.icon,
                completion,
            );
        }
    }

    /// Actions by their label: `umb` for `Umbenennen`.
    fn labels(&mut self, said: &str) {
        let world = self.world;
        let said = fold(said);
        for (index, action) in world.catalogue.actions.iter().enumerate() {
            let label = fold(&action.label);
            let word = |word: &str| said.len() >= 3 && word.starts_with(&said);
            let rank = if label.starts_with(&said) {
                125
            } else if label.split(' ').any(word) {
                105
            } else {
                continue;
            };
            let pattern = world.catalogue.patterns.iter().find(|pattern| {
                pattern.action == index
                    && self.speaks(pattern)
                    && self.whole(pattern)
                    && !pattern.is_bare()
            });
            let Some(pattern) = pattern else {
                continue;
            };
            let (start, more) = self.continuation(pattern, 0);
            let mut completion = capital(&start);
            if more {
                completion.push(' ');
            }
            let example = self.example(pattern);
            self.add(
                rank,
                action.label.clone(),
                example,
                &action.icon,
                completion,
            );
        }
    }

    /// Values that are enough by themselves: `Dunkel`.
    fn values(&mut self, said: &str) {
        let world = self.world;
        let said = fold(said);
        for pattern in world
            .catalogue
            .patterns
            .iter()
            .filter(|pattern| pattern.is_bare())
        {
            let action = &world.catalogue.actions[pattern.action];
            let [Element::Slot { parameter, .. }] = pattern.elements.as_slice() else {
                continue;
            };
            if action.id == START {
                continue;
            }
            for choice in &action.parameters[*parameter].choices {
                if fold(&choice.label).starts_with(&said) {
                    let title = alloc::format!("{}: {}", action.label, choice.label);
                    self.add(
                        120,
                        title,
                        String::new(),
                        &action.icon,
                        choice.label.clone(),
                    );
                }
            }
        }
    }

    fn applications(&mut self, said: &str) {
        let Some(action) = self.world.catalogue.find(START) else {
            return;
        };
        let said = fold(said);
        for choice in action.parameters.iter().flat_map(|p| &p.choices) {
            if self.is_planned(START, &choice.value) {
                continue;
            }
            let name = fold(&choice.label);
            let word = |word: &String| fold(word).starts_with(&said);
            let rank = if name.starts_with(&said) {
                150
            } else if choice.words.iter().any(word) {
                130
            } else if said.len() >= 3 && name.contains(&said) {
                110
            } else {
                continue;
            };
            self.add(
                rank,
                choice.label.clone(),
                self.texts.application().into(),
                &action.icon,
                self.texts.start(&choice.label),
            );
        }
    }

    fn search(&mut self, text: &str, rank: i32) {
        if self.world.catalogue.find(FIND).is_none() || text.is_empty() || text.len() > 80 {
            return;
        }
        let quoted = quote(text, self.goal.locale);
        self.add(
            rank,
            self.texts.search_title(&quoted),
            self.texts.search_detail().into(),
            "discovery",
            self.texts.search(&quoted),
        );
    }

    /// Something to begin with: what was used last, and what is possible.
    fn beginning(&mut self) {
        let world = self.world;
        let mut recent: Vec<&Entry> = Vec::new();
        for entry in world.index.entries() {
            if entry.is_internal() || entry.recovery {
                continue;
            }
            let place = recent.partition_point(|other| other.modified >= entry.modified);
            if place < 3 {
                recent.insert(place, entry);
                recent.truncate(3);
            }
        }
        for (place, entry) in recent.into_iter().enumerate() {
            self.open(entry, 100 - place as i32);
        }
        self.examples(&BASICS[..5]);
    }

    /// How to say what these actions do.
    fn examples(&mut self, actions: &[&str]) {
        let world = self.world;
        for (place, id) in actions.iter().enumerate() {
            let action = world
                .catalogue
                .actions
                .iter()
                .position(|action| action.id == *id);
            let pattern = world
                .catalogue
                .patterns
                .iter()
                .find(|pattern| Some(pattern.action) == action && self.speaks(pattern));
            let (Some(action), Some(pattern)) = (action, pattern) else {
                continue;
            };
            let descriptor = &world.catalogue.actions[action];
            let (start, more) = self.continuation(pattern, 0);
            let mut completion = capital(&start);
            if more {
                completion.push(' ');
            }
            self.add(
                80 - place as i32,
                descriptor.label.clone(),
                self.example(pattern),
                &descriptor.icon,
                completion,
            );
        }
    }
}

/// Where the token starts, with its quotation mark.
fn start_of(text: &str, token: &Token) -> usize {
    match token.kind {
        Kind::Quoted => text[..token.start]
            .char_indices()
            .next_back()
            .map_or(0, |c| c.0),
        _ => token.start,
    }
}

/// A name in quotation marks that end only where the name ends.
fn quote_name(name: &str, goal: &Goal<'_>) -> String {
    let line = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let (open, close) = match goal.locale.language {
        Language::German => ('„', '“'),
        Language::English => ('“', '”'),
    };
    if line.contains(['„', '“', '”', '"']) {
        return line;
    }
    alloc::format!("{open}{line}{close}")
}

fn asks_for_help(words: &[Token]) -> bool {
    let words = words.iter().filter(|token| token.kind == Kind::Word);
    let words: Vec<&str> = words.map(|word| word.norm.as_str()).collect();
    let said = words.join(" ");
    HELP.contains(&said.as_str())
}

fn advice<'a>(goal: &'a Goal<'a>, world: &'a World<'a>) -> Advice<'a> {
    Advice {
        goal,
        world,
        texts: Texts::new(goal.locale),
        out: Vec::new(),
        planned: None,
    }
}

/// Continuations of an unfinished goal, best first. Fast enough for every key
/// press.
pub fn suggest(goal: &Goal<'_>, world: &World<'_>) -> Vec<Suggestion> {
    let mut advice = advice(goal, world);
    let text = goal.text.trim();
    if text.is_empty() {
        advice.beginning();
        return advice.finish();
    }
    if let Some(answer) = calc::calculate(text, goal.locale) {
        let (title, detail) = (answer.result, answer.question);
        advice.add(300, title, detail, "action", text.into());
        return advice.finish();
    }
    let (words, complete) = tokens(text);
    if !complete {
        return advice.finish();
    }
    advice.complete();
    if advice.out.is_empty() && asks_for_help(&words) {
        advice.examples(&BASICS);
        return advice.finish();
    }
    advice.actions(&words);
    advice.labels(text);
    advice.values(text);
    advice.applications(text);
    if words.len() <= 8 {
        let found = world
            .index
            .find(text, |entry| !entry.is_internal() && !entry.recovery);
        for (place, found) in found.iter().take(5).enumerate() {
            let entry = &world.index.entries()[found.entry];
            advice.open(entry, 60 + found.score as i32 - place as i32);
        }
    }
    if advice.out.is_empty() {
        advice.search(text, 10);
    }
    advice.finish()
}

/// Says why a goal was not understood, and what would be similar.
pub fn advise(
    goal: &Goal<'_>,
    world: &World<'_>,
    why: &Misunderstanding,
) -> (String, Vec<Suggestion>) {
    let mut advice = advice(goal, world);
    let texts = Texts::new(goal.locale);
    let reason = match why {
        Misunderstanding::Empty => texts.why_empty().into(),
        Misunderstanding::Unknown => texts.why_unknown().into(),
        Misunderstanding::TooLong => texts.why_too_long().into(),
        // Part of a sentence is no name that could be missing: said like
        // that, it reads as if something were lost.
        Misunderstanding::Object(Missing::Name { text, .. }) if is_sentence(&tokens(text).0, 5) => {
            texts.why_unknown().into()
        }
        Misunderstanding::Object(Missing::Name { text, .. }) => {
            texts.why_name(quote(text, goal.locale))
        }
        Misunderstanding::Object(Missing::Collection(name)) => {
            texts.why_collection(quote(name, goal.locale))
        }
        Misunderstanding::Object(Missing::Several(name)) => {
            texts.why_several(quote(name, goal.locale))
        }
        Misunderstanding::Object(Missing::Condition(part)) => {
            texts.why_condition(quote(part, goal.locale))
        }
        Misunderstanding::Object(Missing::Nothing) => texts.why_nothing().into(),
        Misunderstanding::Object(Missing::NoFocus) => texts.why_focus().into(),
        Misunderstanding::Object(Missing::TooMany) => texts.why_many().into(),
        Misunderstanding::Object(Missing::NotOne) => texts.why_not_one().into(),
        Misunderstanding::TooMany(count) => texts.why_repeat(*count as i64),
        // Nothing that sounds alike would help.
        Misunderstanding::Unavailable(what) => {
            let what = match what {
                Unavailable::LockScreen => texts.cannot_lock(),
                Unavailable::Screenshot => texts.cannot_screenshot(),
                Unavailable::Print => texts.cannot_print(),
                Unavailable::Mail => texts.cannot_mail(),
                Unavailable::Browse => texts.cannot_browse(),
                Unavailable::Reminder => texts.cannot_remind(),
            };
            return (texts.why_unavailable(what), Vec::new());
        }
        Misunderstanding::Forgotten(why) => {
            let reason = match why {
                Stale::Nothing => texts.why_no_result(),
                Stale::Moved => texts.why_moved(),
                Stale::Old => texts.why_old(),
            };
            return (reason.into(), Vec::new());
        }
        Misunderstanding::NotTakenBack => {
            return (texts.why_not_taken_back().into(), Vec::new());
        }
        Misunderstanding::Argument { action, label } => {
            let action = world.catalogue.find(action);
            texts.why_argument(action.map_or("", |action| action.label.as_str()), label)
        }
    };
    if goal.text.trim().is_empty() || *why == Misunderstanding::TooLong {
        advice.beginning();
        return (reason, advice.finish());
    }
    let (words, _) = tokens(goal.text);
    if asks_for_help(&words) {
        advice.examples(&BASICS);
        return (texts.why_help().into(), advice.finish());
    }
    advice.actions(&words);
    // Actions that share words with the goal.
    let reading = world.catalogue.vocabulary.read(&words);
    let mut shared: Vec<(i32, &Pattern)> = Vec::new();
    for pattern in &world.catalogue.patterns {
        if !advice.speaks(pattern) || !advice.whole(pattern) {
            continue;
        }
        let mut count = 0;
        let mut size = 0;
        for element in &pattern.elements {
            let Element::Words {
                any,
                optional: false,
            } = element
            else {
                continue;
            };
            size += 1;
            let known = |token: usize| {
                words[token].norm.len() > 3 && reading[token].iter().any(|(id, _)| any.contains(id))
            };
            count += (0..words.len()).any(known) as i32;
        }
        if count > 0 {
            let rank = 20 + 10 * count - size;
            match shared
                .iter_mut()
                .find(|other| other.1.action == pattern.action)
            {
                Some(other) if other.0 >= rank => {}
                Some(other) => *other = (rank, pattern),
                None => shared.push((rank, pattern)),
            }
        }
    }
    shared.sort_by_key(|found| core::cmp::Reverse(found.0));
    for (rank, pattern) in shared.into_iter().take(3) {
        let descriptor = &world.catalogue.actions[pattern.action];
        let (start, more) = advice.continuation(pattern, 0);
        let mut completion = capital(&start);
        if more {
            completion.push(' ');
        }
        let example = advice.example(pattern);
        let detail = texts.example(&example);
        advice.add(
            rank,
            descriptor.label.clone(),
            detail,
            &descriptor.icon,
            completion,
        );
    }
    for word in words.iter().filter(|word| word.norm.chars().count() > 3) {
        let said = &goal.text[word.start..word.end];
        for found in world
            .index
            .find(said, |entry| !entry.is_internal())
            .iter()
            .take(2)
        {
            if found.score >= 74 {
                let entry = &world.index.entries()[found.entry];
                advice.open(entry, 15 + found.score as i32 / 10);
            }
        }
    }
    let text = goal.text.trim().trim_end_matches(['?', '!', '.']);
    advice.search(text, 12);
    (reason, advice.finish())
}
