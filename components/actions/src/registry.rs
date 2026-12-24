//! Actions of other components. They are there as long as the connection of
//! their provider is.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_action_kit::{Failure, Texts as Kit};
use synordel_contracts::CallError;
use synordel_contracts::actions::action_provider;
use synordel_contracts::actions::{ActionDescriptor, ActionError};
use synordel_i18n::Locale;
use synordel_rt::idl::wire;
use synordel_rt::time;

use crate::Texts;
use crate::call::{Call, Done};
use crate::catalogue::{is_id, is_reserved};
use crate::undo::{Obstacle, Undo};

/// Actions of one provider, and providers at once.
const MAX_ACTIONS: usize = 64;
const MAX_PROVIDERS: usize = 64;
/// All descriptors of others together; the list has to fit into a message.
const MAX_SIZE: usize = 20 << 10;
/// Time for an action, and for questions about it.
const ACTION: Duration = Duration::from_secs(120);
const QUESTION: Duration = Duration::from_secs(5);

pub struct Provider {
    pub id: u64,
    pub component: String,
    pub client: action_provider::Client,
    actions: Vec<ActionDescriptor>,
    size: usize,
    /// Connection it registered on; a new registration there replaces it.
    owner: u64,
}

#[derive(Default)]
pub struct Registry {
    providers: RefCell<Vec<Rc<Provider>>>,
    last: Cell<u64>,
}

fn size(actions: &[ActionDescriptor]) -> usize {
    let size =
        |action: &ActionDescriptor| wire::to_bytes(action.clone()).map_or(MAX_SIZE, |b| b.len());
    actions.iter().map(size).sum()
}

/// Whether a descriptor makes sense: an id of its own and distinct names.
fn is_good(action: &ActionDescriptor) -> bool {
    let names = &action.parameters;
    let distinct = names.iter().enumerate().all(|(index, parameter)| {
        !parameter.name.is_empty() && names[..index].iter().all(|p| p.name != parameter.name)
    });
    is_id(&action.id) && !is_reserved(&action.id) && !action.label.trim().is_empty() && distinct
}

impl Registry {
    /// Adds the actions of a component. Several instances of an application
    /// may offer the same ones; the latest carries them out.
    pub fn add(
        &self,
        component: &str,
        owner: u64,
        client: action_provider::Client,
        actions: Vec<ActionDescriptor>,
    ) -> Option<Rc<Provider>> {
        let mut providers = self.providers.borrow_mut();
        let others = || providers.iter().filter(|provider| provider.owner != owner);
        let taken = |action: &ActionDescriptor| {
            others().any(|provider| {
                provider.component != component
                    && provider.actions.iter().any(|a| a.id == action.id)
            })
        };
        let own_size = size(&actions);
        // Instances of one application share their descriptors in the list.
        let used: usize = others()
            .filter(|provider| provider.component != component)
            .map(|provider| provider.size)
            .sum();
        let distinct = |index: usize| actions[..index].iter().all(|a| a.id != actions[index].id);
        let good = !actions.is_empty()
            && actions.len() <= MAX_ACTIONS
            && providers.len() < MAX_PROVIDERS
            && used + own_size <= MAX_SIZE
            && actions
                .iter()
                .all(|action| is_good(action) && !taken(action))
            && (0..actions.len()).all(distinct);
        if !good {
            return None;
        }
        self.last.set(self.last.get() + 1);
        let provider = Rc::new(Provider {
            id: self.last.get(),
            component: component.into(),
            client,
            actions,
            size: own_size,
            owner,
        });
        providers.retain(|other| other.owner != owner);
        providers.push(provider.clone());
        Some(provider)
    }

    /// False if it was replaced before.
    pub fn remove(&self, id: u64) -> bool {
        let mut providers = self.providers.borrow_mut();
        let count = providers.len();
        providers.retain(|provider| provider.id != id);
        providers.len() < count
    }

    pub fn list(&self) -> Vec<ActionDescriptor> {
        let mut out: Vec<ActionDescriptor> = Vec::new();
        for provider in self.providers.borrow().iter().rev() {
            for action in &provider.actions {
                if out.iter().all(|other| other.id != action.id) {
                    out.push(action.clone());
                }
            }
        }
        out
    }

    pub fn find(&self, action: &str) -> Option<(ActionDescriptor, Rc<Provider>)> {
        self.providers.borrow().iter().rev().find_map(|provider| {
            let found = provider.actions.iter().find(|known| known.id == action)?;
            Some((found.clone(), provider.clone()))
        })
    }

    fn get(&self, id: u64) -> Option<Rc<Provider>> {
        let providers = self.providers.borrow();
        providers.iter().find(|provider| provider.id == id).cloned()
    }

    pub fn set_locale(&self, locale: Locale) {
        for provider in self.providers.borrow().iter() {
            let _ = provider.client.set_locale(locale.language.code());
        }
    }

    /// Takes back what a provider did.
    pub async fn undo(&self, provider: u64, token: u64, texts: &Texts) -> Result<(), Obstacle> {
        let Some(provider) = self.get(provider) else {
            let expired = Failure::new(ActionError::Expired, texts.undo_expired());
            return Err(Obstacle::lasting(expired));
        };
        let result = time::timeout(ACTION, provider.client.undo(token)).await;
        // Whoever answers has looked at it.
        let lasting = matches!(result, Ok(Err(CallError::Service(_))));
        let answer = provider.answer(result, texts).await;
        answer
            .map(|_| ())
            .map_err(|failure| Obstacle { failure, lasting })
    }
}

impl Provider {
    async fn answer<T>(
        &self,
        result: Result<Result<T, CallError<ActionError>>, time::Elapsed>,
        texts: &Texts,
    ) -> Result<T, Failure> {
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(CallError::Service(error))) => {
                let reason = time::timeout(QUESTION, self.client.reason()).await;
                let reason = match reason {
                    Ok(Ok(reason)) if !reason.trim().is_empty() => reason,
                    _ => texts.problem_refused().into(),
                };
                Err(Failure::new(error, reason))
            }
            _ => Err(Failure::failed(texts.problem_provider())),
        }
    }

    /// What would happen, for actions without a sentence.
    pub async fn preview(&self, call: &Call) -> Result<String, Failure> {
        let request = self.client.preview(&call.action, call.arguments.as_slice());
        let result = time::timeout(QUESTION, request).await;
        self.answer(result, &call.texts()).await
    }

    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        let _ = self.client.set_locale(call.locale.language.code());
        let arguments = call.arguments.as_slice();
        let request = self
            .client
            .invoke(&call.action, arguments, call.origin, &call.author);
        let result = time::timeout(ACTION, request).await;
        let outcome = self.answer(result, &call.texts()).await?;
        Ok(Done {
            value: outcome.value,
            summary: outcome.summary,
            undo: (outcome.undo != 0).then_some(Undo::Provider {
                provider: self.id,
                token: outcome.undo,
            }),
        })
    }
}

/// Checks the arguments of an action that may not exist.
pub fn unknown(action: &str, locale: Locale) -> Failure {
    let reason = Kit::new(locale).problem_unknown(action);
    Failure::new(ActionError::UnknownAction, reason)
}
