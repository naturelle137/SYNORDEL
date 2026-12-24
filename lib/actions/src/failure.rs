use alloc::string::String;
use core::fmt;

use synordel_contracts::actions::ActionError;

/// Why an action did not happen: the error for programs and one sentence for
/// the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub error: ActionError,
    pub reason: String,
}

impl Failure {
    pub fn new(error: ActionError, reason: impl Into<String>) -> Failure {
        Failure {
            error,
            reason: reason.into(),
        }
    }

    pub fn failed(reason: impl Into<String>) -> Failure {
        Failure::new(ActionError::Failed, reason)
    }

    pub fn arguments(reason: impl Into<String>) -> Failure {
        Failure::new(ActionError::BadArguments, reason)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.error, self.reason)
    }
}

impl core::error::Error for Failure {}
