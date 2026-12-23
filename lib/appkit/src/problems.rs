//! Errors of the services as sentences: what happened and what to do.

use alloc::string::String;

use synordel_contracts::actions::ActionError;
use synordel_contracts::storage::StoreError;
use synordel_i18n::Locale;
use synordel_idl::CallError;

use crate::texts::Texts;

/// Errors with a sentence for the user.
pub trait Explain {
    fn explain(&self, locale: Locale) -> String;
}

impl Explain for StoreError {
    fn explain(&self, locale: Locale) -> String {
        let t = Texts::new(locale);
        match self {
            StoreError::NotFound => t.store_error_not_found(),
            StoreError::Conflict => t.store_error_conflict(),
            StoreError::Denied => t.store_error_denied(),
            StoreError::NoSpace => t.store_error_no_space(),
            StoreError::Corrupt => t.store_error_corrupt(),
            StoreError::Invalid => t.store_error_invalid(),
            StoreError::Device => t.store_error_device(),
        }
        .into()
    }
}

impl Explain for ActionError {
    fn explain(&self, locale: Locale) -> String {
        let t = Texts::new(locale);
        match self {
            ActionError::UnknownAction => t.action_error_unknown_action(),
            ActionError::BadArguments => t.action_error_bad_arguments(),
            ActionError::Denied => t.action_error_denied(),
            ActionError::NeedsConsent => t.action_error_needs_consent(),
            ActionError::Failed => t.action_error_failed(),
            ActionError::Expired => t.action_error_expired(),
        }
        .into()
    }
}

impl Explain for core::convert::Infallible {
    fn explain(&self, _: Locale) -> String {
        match *self {}
    }
}

impl<E: Explain> Explain for CallError<E> {
    fn explain(&self, locale: Locale) -> String {
        let t = Texts::new(locale);
        match self {
            CallError::Service(error) => error.explain(locale),
            CallError::Disconnected => t.call_error_disconnected().into(),
            _ => t.call_error_other().into(),
        }
    }
}
