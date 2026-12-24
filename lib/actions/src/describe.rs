use alloc::vec::Vec;

use synordel_contracts::actions::{ActionDescriptor, Effect, Parameter, ParameterChoice};
use synordel_contracts::common::{Value, ValueType};

/// Builds an [`ActionDescriptor`].
pub struct Describe(ActionDescriptor);

impl Describe {
    pub fn new(id: &str, label: &str, effect: Effect) -> Describe {
        Describe(ActionDescriptor {
            id: id.into(),
            label: label.into(),
            icon: "action".into(),
            effect,
            ..ActionDescriptor::default()
        })
    }

    pub fn description(mut self, text: &str) -> Self {
        self.0.description = text.into();
        self
    }

    /// See `ActionDescriptor.sentence`.
    pub fn sentence(mut self, text: &str) -> Self {
        self.0.sentence = text.into();
        self
    }

    pub fn icon(mut self, name: &str) -> Self {
        self.0.icon = name.into();
        self
    }

    pub fn returns(mut self, kind: ValueType) -> Self {
        self.0.returns = kind;
        self
    }

    /// Offered in the menu of objects of these kinds.
    pub fn on(mut self, kinds: &[&str]) -> Self {
        self.0.applies_to = kinds.iter().map(|&kind| kind.into()).collect();
        self
    }

    pub fn parameter(mut self, parameter: Parameter) -> Self {
        self.0.parameters.push(parameter);
        self
    }

    pub fn phrases(mut self, phrases: &[&str]) -> Self {
        self.0.phrases = phrases.iter().map(|&phrase| phrase.into()).collect();
        self
    }

    pub fn build(self) -> ActionDescriptor {
        self.0
    }
}

/// A required parameter; change its public fields for more.
pub fn parameter(name: &str, label: &str, kind: ValueType) -> Parameter {
    Parameter {
        name: name.into(),
        label: label.into(),
        r#type: kind,
        required: true,
        ..Parameter::default()
    }
}

pub fn text(name: &str, label: &str) -> Parameter {
    parameter(name, label, ValueType::Text)
}

/// One object of these kinds, empty = any.
pub fn object(name: &str, label: &str, kinds: &[&str]) -> Parameter {
    Parameter {
        kinds: kinds.iter().map(|&kind| kind.into()).collect(),
        ..parameter(name, label, ValueType::Object)
    }
}

pub fn choice(value: Value, label: &str, words: &[&str]) -> ParameterChoice {
    ParameterChoice {
        value,
        label: label.into(),
        words: words.iter().map(|&word| word.into()).collect::<Vec<_>>(),
    }
}
