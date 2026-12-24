use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::{ObjectId, Property, Value};

/// The arguments of a call after [`crate::check`]: names occur once, `None`
/// means absent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Arguments(Vec<Property>);

impl Arguments {
    /// In a fixed order, so that equal calls compare equal.
    pub fn new(mut properties: Vec<Property>) -> Arguments {
        properties.retain(|property| property.value != Value::None);
        properties.sort_by(|a, b| a.name.cmp(&b.name));
        Arguments(properties)
    }

    pub fn with(self, name: &str, value: Value) -> Arguments {
        let mut all = self.0;
        all.retain(|property| property.name != name);
        all.push(Property {
            name: name.into(),
            value,
        });
        Arguments::new(all)
    }

    pub fn as_slice(&self) -> &[Property] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<Property> {
        self.0
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0
            .iter()
            .find(|property| property.name == name)
            .map(|property| &property.value)
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        match self.get(name)? {
            Value::Int(number) => Some(*number),
            _ => None,
        }
    }

    pub fn time(&self, name: &str) -> Option<i64> {
        match self.get(name)? {
            Value::Time(time) => Some(*time),
            _ => None,
        }
    }

    pub fn bytes(&self, name: &str) -> Option<&[u8]> {
        match self.get(name)? {
            Value::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// The first object of a parameter.
    pub fn object(&self, name: &str) -> Option<ObjectId> {
        self.objects(name).first().copied()
    }

    /// All objects of a parameter, for one that takes many. Each once.
    pub fn objects(&self, name: &str) -> Vec<ObjectId> {
        let mut out = Vec::new();
        if let Some(value) = self.get(name) {
            collect(value, &mut out);
        }
        out
    }

    /// Every object in any argument.
    pub fn all_objects(&self) -> Vec<ObjectId> {
        let mut out = Vec::new();
        for property in &self.0 {
            collect(&property.value, &mut out);
        }
        out
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|property| &property.name)
    }
}

/// Values are at most as deep as a message allows.
fn collect(value: &Value, out: &mut Vec<ObjectId>) {
    match value {
        Value::Object(id) if !out.contains(id) => out.push(*id),
        Value::List(items) => items.iter().for_each(|item| collect(item, out)),
        _ => {}
    }
}
