//! Arguments against their descriptor. What needs the store (does the object
//! exist, is it of the right kind) is up to the caller.

use alloc::vec::Vec;

use synordel_contracts::actions::{ActionDescriptor, Parameter};
use synordel_contracts::common::{Property, Value, ValueType};
use synordel_i18n::Locale;

use crate::{Arguments, Failure, Texts};

/// `image/*` stands for a group, `*` for everything.
pub fn kind_matches(pattern: &str, kind: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(group) => kind.starts_with(group),
        None => pattern == kind,
    }
}

fn type_of(value: &Value) -> ValueType {
    match value {
        Value::None => ValueType::None,
        Value::Bool(_) => ValueType::Bool,
        Value::Int(_) => ValueType::Int,
        Value::Float(_) => ValueType::Float,
        Value::Text(_) => ValueType::Text,
        Value::Time(_) => ValueType::Time,
        Value::Object(_) => ValueType::Object,
        Value::Bytes(_) => ValueType::Bytes,
        Value::List(_) => ValueType::List,
    }
}

fn single(parameter: &Parameter, value: &Value, texts: &Texts) -> Result<(), Failure> {
    let label = &parameter.label;
    if let Value::Float(number) = value
        && !number.is_finite()
    {
        return Err(Failure::arguments(texts.problem_wrong_type(label)));
    }
    if parameter.r#type != ValueType::None && type_of(value) != parameter.r#type {
        return Err(Failure::arguments(texts.problem_wrong_type(label)));
    }
    let allowed = &parameter.choices;
    if !allowed.is_empty() && !allowed.iter().any(|choice| choice.value == *value) {
        return Err(Failure::arguments(texts.problem_not_allowed(label)));
    }
    Ok(())
}

/// Checks names, types, number and allowed values of all arguments.
pub fn check(
    descriptor: &ActionDescriptor,
    arguments: Vec<Property>,
    locale: Locale,
) -> Result<Arguments, Failure> {
    let texts = Texts::new(locale);
    for (index, property) in arguments.iter().enumerate() {
        let name = property.name.as_str();
        if arguments[..index].iter().any(|other| other.name == name) {
            return Err(Failure::arguments(texts.problem_twice(name)));
        }
        let parameter = descriptor.parameters.iter().find(|p| p.name == name);
        let Some(parameter) = parameter else {
            return Err(Failure::arguments(texts.problem_unknown_argument(name)));
        };
        match &property.value {
            Value::None => {}
            Value::List(items) if parameter.many => {
                if items.is_empty() {
                    let reason = texts.problem_nothing_chosen(&parameter.label);
                    return Err(Failure::arguments(reason));
                }
                for item in items {
                    single(parameter, item, &texts)?;
                }
            }
            Value::List(_) if parameter.r#type == ValueType::Object => {
                let reason = texts.problem_too_many(&parameter.label);
                return Err(Failure::arguments(reason));
            }
            value => single(parameter, value, &texts)?,
        }
    }
    let arguments = Arguments::new(arguments);
    for parameter in &descriptor.parameters {
        if parameter.required && arguments.get(&parameter.name).is_none() {
            let reason = texts.problem_missing(&parameter.label);
            return Err(Failure::arguments(reason));
        }
    }
    Ok(arguments)
}
