//! From goals in the user's words to plans of typed actions.
//!
//! The rules here understand German and English without any model: phrases of
//! the actions ([`Catalogue`]) are matched against the words of the goal, names
//! and descriptions are looked up among the objects ([`Index`]). The result is
//! a [`Proposal`], never an effect: the action service decides what is allowed
//! and the user what happens.
//!
//! A later interpreter with a model implements [`Interpreter`] as [`Rules`]
//! does. Whatever it proposes goes through [`Proposal::check`] and the same
//! action service. See `README.md`.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod advice;
pub mod calc;
mod catalogue;
mod dialogue;
mod index;
mod moments;
mod phrase;
mod reference;
mod rules;
mod sets;
mod words;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::{Failure, check};
use synordel_contracts::actions::Effect;
use synordel_contracts::common::{ObjectId, Property};
use synordel_contracts::intent::intent::Step;
use synordel_i18n::Locale;

synordel_i18n::catalogue!(Texts, "i18n");

pub use advice::Unavailable;
pub use advice::{advise, suggest};
pub use catalogue::Catalogue;
pub use dialogue::{
    BOUND, Choice, Done, Follow, Given, Memory, Next, Part, Question, REMEMBERED, Stale, Turn,
    answer, converse, follow, subjects, understand,
};
pub use index::{COLLECTION, Entry, Index, Match, TAGS};
pub use reference::Missing;
pub use rules::{MAX_STEPS, NAMED, PAGE, Reading, describe_steps, items, objects, read, strongest};

/// What the user wants, as they said it.
#[derive(Clone, Copy, Debug)]
pub struct Goal<'a> {
    pub text: &'a str,
    /// The object the user is looking at.
    pub focus: Option<ObjectId>,
    /// Nanoseconds since 1970-01-01 UTC.
    pub now: i64,
    /// Language of the answer and time zone. Goals are understood in every
    /// language.
    pub locale: Locale,
    /// What the dialogue before adds to the words.
    pub given: Option<&'a Given>,
}

/// What an interpretation is based on.
#[derive(Clone, Copy)]
pub struct World<'a> {
    pub index: &'a Index,
    pub catalogue: &'a Catalogue,
    /// Objects found by content, by what was searched for.
    pub searches: &'a BTreeMap<Search, Vec<ObjectId>>,
}

/// A look into the contents.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Search {
    pub text: String,
    /// Only whole words, but for their endings: something will be changed.
    pub whole: bool,
}

/// A plan. Nothing in it has been done or allowed.
#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    /// The goal as understood, in the user's language.
    pub understanding: String,
    pub steps: Vec<Step>,
    /// 1..=100.
    pub confidence: u32,
    /// Meanings of a name that are not among the plans.
    pub others: u32,
}

impl Proposal {
    pub fn max_effect(&self) -> Effect {
        strongest(&self.steps)
    }

    fn same(&self, steps: &[Step]) -> bool {
        let plain = |step: &Step| (step.action.clone(), step.arguments.clone());
        self.steps.iter().map(plain).eq(steps.iter().map(plain))
    }

    /// Whether every step is a call the catalogue knows, with arguments that
    /// fit, and refers to earlier steps only. Whoever proposed it.
    pub fn check(&self, catalogue: &Catalogue, locale: Locale) -> Result<(), Failure> {
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return Err(Failure::arguments(""));
        }
        for (index, step) in self.steps.iter().enumerate() {
            let action = catalogue.find(&step.action).ok_or_else(|| {
                let texts = synordel_action_kit::Texts::new(locale);
                Failure::new(
                    synordel_contracts::actions::ActionError::UnknownAction,
                    texts.problem_unknown(&step.action),
                )
            })?;
            let arguments: Vec<Property> = step.arguments.clone();
            let checked = check(action, arguments, locale)?;
            let later = |id: &ObjectId| step_of(*id).is_some_and(|step| usize::from(step) > index);
            if checked.all_objects().iter().any(later) || step.effect != action.effect {
                return Err(Failure::arguments(""));
            }
        }
        Ok(())
    }
}

/// Why there is no plan.
#[derive(Clone, Debug, PartialEq)]
pub enum Misunderstanding {
    /// Nothing was said.
    Empty,
    /// No phrase fits.
    Unknown,
    TooLong,
    /// An object could not be found.
    Object(Missing),
    /// The action is clear, but something is missing.
    Argument {
        action: String,
        label: String,
    },
    /// An action for one object and too many of them.
    TooMany(usize),
    /// Something Synordel cannot do at all, in the user's words for it.
    Unavailable(Unavailable),
    /// The goal refers to a result that does not count any more.
    Forgotten(Stale),
    /// The last result cannot be taken back or cut down.
    NotTakenBack,
}

/// Proposes plans for goals. The only thing a model will ever do in Synordel's
/// intents: it gets the world and gives a proposal.
#[allow(
    async_fn_in_trait,
    reason = "components have one executor on one thread"
)]
pub trait Interpreter {
    /// Shown with every plan.
    fn name(&self) -> &str;

    /// `search` looks up which objects contain some words.
    async fn propose(
        &self,
        goal: &Goal<'_>,
        knowledge: &impl Knowledge,
    ) -> Result<Vec<Proposal>, Misunderstanding>;
}

/// Access to the world while a proposal is made.
#[allow(
    async_fn_in_trait,
    reason = "components have one executor on one thread"
)]
pub trait Knowledge {
    /// Lends the current state; it may change between two calls.
    fn look<R>(&self, with: impl FnOnce(&Index, &Catalogue) -> R) -> R;

    /// Objects whose name or content has all these words.
    async fn search(&self, wanted: &Search) -> Vec<ObjectId>;
}

/// The interpreter without a model.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rules;

impl Interpreter for Rules {
    fn name(&self) -> &str {
        "rules"
    }

    async fn propose(
        &self,
        goal: &Goal<'_>,
        knowledge: &impl Knowledge,
    ) -> Result<Vec<Proposal>, Misunderstanding> {
        let mut searches = BTreeMap::new();
        // Every round looks for one more text.
        for _ in 0..6 {
            let reading = knowledge.look(|index, catalogue| {
                let world = World {
                    index,
                    catalogue,
                    searches: &searches,
                };
                read(goal, &world)
            });
            match reading {
                Reading::Plans(plans) => return Ok(plans),
                Reading::Not(why) => return Err(why),
                Reading::Search(wanted) => {
                    let found = knowledge.search(&wanted).await;
                    searches.insert(wanted, found);
                }
            }
        }
        Err(Misunderstanding::Unknown)
    }
}

/// Stands for the result of a step of the same plan, counted from 1.
pub fn result_of(step: u8) -> ObjectId {
    let mut bytes = [0; 16];
    bytes[15] = step;
    ObjectId { bytes }
}

/// The step whose result `id` stands for.
pub fn step_of(id: ObjectId) -> Option<u8> {
    let [zeros @ .., step] = id.bytes;
    (step > 0 && zeros.iter().all(|byte| *byte == 0)).then_some(step)
}
