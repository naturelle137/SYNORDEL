//! The actions of the system, prepared for the rules.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::actions::{ActionDescriptor, Effect};
use synordel_contracts::common::ValueType;

use crate::phrase::{Pattern, Vocabulary, compile};

#[derive(Default)]
pub struct Catalogue {
    pub actions: Vec<ActionDescriptor>,
    pub(crate) patterns: Vec<Pattern>,
    pub(crate) vocabulary: Vocabulary,
    /// Phrases that could not be used, with the reason.
    pub problems: Vec<String>,
}

impl Catalogue {
    /// Never fails: a phrase with an error is left out and reported.
    pub fn new(mut actions: Vec<ActionDescriptor>) -> Catalogue {
        let mut catalogue = Catalogue::default();
        for (index, action) in actions.iter_mut().enumerate() {
            if action.phrases.is_empty() {
                action.phrases = from_label(action);
            }
            for phrase in 0..action.phrases.len() {
                // Not to be asked for in words.
                if action.phrases[phrase] == "-" {
                    continue;
                }
                match compile(action, index, phrase, &mut catalogue.vocabulary) {
                    Ok(patterns) => catalogue.patterns.extend(patterns),
                    Err(problem) => catalogue.problems.push(alloc::format!(
                        "{}: `{}`: {problem}",
                        action.id,
                        action.phrases[phrase]
                    )),
                }
            }
        }
        catalogue.actions = actions;
        catalogue
    }

    pub fn find(&self, id: &str) -> Option<&ActionDescriptor> {
        self.actions.iter().find(|action| action.id == id)
    }

    /// Kind of the objects an action makes, as far as the catalogue says.
    pub(crate) fn made_by(&self, id: &str) -> Option<&str> {
        self.actions
            .iter()
            .flat_map(|action| &action.parameters)
            .find(|parameter| !parameter.creator.is_empty() && parameter.creator == id)
            .and_then(|parameter| parameter.kinds.first())
            .map(String::as_str)
    }

    /// Whether the action takes back or destroys nothing.
    pub(crate) fn effect(&self, id: &str) -> Effect {
        self.find(id).map_or(Effect::Irreversible, |a| a.effect)
    }
}

/// An action without phrases can be asked for by its label.
fn from_label(action: &ActionDescriptor) -> Vec<String> {
    let label: String = action
        .label
        .chars()
        .map(|c| if "{}()[]|".contains(c) { ' ' } else { c })
        .collect();
    let required: Vec<_> = action.parameters.iter().filter(|p| p.required).collect();
    match required.as_slice() {
        [] => alloc::vec![label],
        [one] if matches!(one.r#type, ValueType::Object | ValueType::Text) => {
            let name = &one.name;
            alloc::vec![
                alloc::format!("{label} {{{name}}}"),
                alloc::format!("{{{name}}} {label}"),
                alloc::format!("{label} : {{{name}}}"),
            ]
        }
        _ => Vec::new(),
    }
}
