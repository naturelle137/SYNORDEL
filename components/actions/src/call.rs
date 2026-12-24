//! One call on its way to a provider of the system, and what comes back.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::{Arguments, Failure, join, quote};
use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin, Value};
use synordel_contracts::storage::{ObjectInfo, StoreError};
use synordel_i18n::Locale;

use crate::Texts;
use crate::undo::Undo;

pub struct Call {
    pub action: String,
    pub arguments: Arguments,
    pub origin: Origin,
    pub author: String,
    pub locale: Locale,
    pub now: i64,
    /// Every object in the arguments.
    pub objects: BTreeMap<ObjectId, ObjectInfo>,
    /// Collections the caller is restricted to; new objects go there, too.
    pub scopes: Vec<ObjectId>,
}

#[derive(Debug, Default)]
pub struct Done {
    pub value: Value,
    pub summary: String,
    pub undo: Option<Undo>,
}

impl Done {
    pub fn new(summary: impl Into<String>) -> Done {
        Done {
            summary: summary.into(),
            ..Done::default()
        }
    }
}

impl Call {
    pub fn texts(&self) -> Texts {
        Texts::new(self.locale)
    }

    pub fn quote(&self, text: &str) -> String {
        quote(text, self.locale)
    }

    /// Name of an object in quotation marks.
    pub fn name(&self, id: ObjectId) -> String {
        let info = self.objects.get(&id);
        self.quote(info.map_or("", |info| info.name.as_str()))
    }

    /// `„A“ und „B“`, or how many they are.
    pub fn names(&self, all: &[ObjectId]) -> String {
        if all.len() > 3 {
            return self.texts().many_count(all.len() as i64);
        }
        let names: Vec<String> = all.iter().map(|id| self.name(*id)).collect();
        join(&names, self.locale)
    }

    pub fn info(&self, id: ObjectId) -> Result<&ObjectInfo, Failure> {
        self.objects
            .get(&id)
            .ok_or_else(|| Failure::failed(self.texts().problem_missing()))
    }

    /// A required object, checked before.
    pub fn object(&self, name: &str) -> Result<ObjectId, Failure> {
        self.arguments
            .object(name)
            .ok_or_else(|| Failure::failed(self.texts().problem_missing()))
    }

    pub fn failure(&self, error: CallError<StoreError>) -> Failure {
        store_failure(error, &self.texts())
    }
}

/// What an error of the store means for the user.
pub fn store_failure(error: CallError<StoreError>, texts: &Texts) -> Failure {
    let reason = match error {
        CallError::Service(StoreError::NotFound) => texts.problem_missing(),
        CallError::Service(StoreError::Conflict) => texts.problem_changed(),
        CallError::Service(StoreError::NoSpace) => texts.problem_space(),
        CallError::Service(StoreError::Corrupt) => texts.problem_damaged(),
        CallError::Service(StoreError::Denied | StoreError::Invalid) => texts.problem_refused(),
        CallError::Encode(_) => texts.problem_refused(),
        _ => texts.problem_storage(),
    };
    Failure::failed(reason)
}
