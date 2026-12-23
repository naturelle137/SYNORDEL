//! The provider side of `contracts/actions.sidl`.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::future::Future;
use core::time::Duration;

use synordel_contracts::actions::action_provider::{self, Context, Server};
use synordel_contracts::actions::{
    ActionDescriptor, ActionError, ActionProvider, Actions, Outcome,
};
use synordel_contracts::common::{Origin, Property, Value};
use synordel_i18n::Locale;
use synordel_rt::exec::{self, CancelOnDrop};
use synordel_rt::sync::Notify;
use synordel_rt::{Startup, time, warn};

use crate::{Arguments, Failure, Texts, check};

/// One call, already checked against the descriptor.
#[derive(Clone, Debug)]
pub struct Call {
    pub action: String,
    pub arguments: Arguments,
    /// Who wants it, for versions the action writes.
    pub origin: Origin,
    pub author: String,
    /// Language of the summary.
    pub locale: Locale,
}

/// What an action has done.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    pub value: Value,
    /// One sentence with real names: `„Einkauf“ exportiert.`
    pub summary: String,
    /// For [`Provider::undo`]; 0 = nothing to undo.
    pub undo: u64,
}

impl Done {
    pub fn new(summary: impl Into<String>) -> Done {
        Done {
            summary: summary.into(),
            ..Done::default()
        }
    }

    pub fn value(self, value: Value) -> Done {
        Done { value, ..self }
    }

    pub fn undo(self, undo: u64) -> Done {
        Done { undo, ..self }
    }
}

/// Offers actions; see the example of the crate.
pub trait Provider: 'static {
    /// All actions with texts in this language.
    fn describe(&self, locale: Locale) -> Vec<ActionDescriptor>;

    /// Carries out one of them.
    fn invoke(&self, call: Call) -> impl Future<Output = Result<Done, Failure>>;

    /// Takes back what returned this token; answers with one sentence.
    fn undo(&self, token: u64, locale: Locale) -> impl Future<Output = Result<String, Failure>> {
        let _ = (token, locale);
        async { Err(Failure::new(ActionError::Expired, "")) }
    }
}

struct Shared<P> {
    provider: P,
    locale: RefCell<Locale>,
    reason: RefCell<String>,
    /// The labels are in another language now.
    changed: Notify,
}

struct Handler<P>(Rc<Shared<P>>);

impl<P: Provider> Handler<P> {
    fn fail(&self, failure: Failure) -> ActionError {
        self.0.reason.replace(failure.reason);
        failure.error
    }

    fn check(&self, action: &str, arguments: Vec<Property>) -> Result<Arguments, ActionError> {
        let locale = *self.0.locale.borrow();
        let all = self.0.provider.describe(locale);
        let Some(descriptor) = all.iter().find(|descriptor| descriptor.id == action) else {
            let reason = Texts::new(locale).problem_unknown(action);
            return Err(self.fail(Failure::new(ActionError::UnknownAction, reason)));
        };
        check(descriptor, arguments, locale).map_err(|failure| self.fail(failure))
    }
}

impl<P: Provider> Server for Handler<P> {
    async fn preview(
        &self,
        _: &Context,
        action: String,
        arguments: Vec<Property>,
    ) -> Result<String, ActionError> {
        self.check(&action, arguments)?;
        // The action service writes previews from `sentence`; this one is for
        // actions without.
        let all = self.0.provider.describe(*self.0.locale.borrow());
        let found = all.into_iter().find(|descriptor| descriptor.id == action);
        found
            .map(|found| found.label)
            .ok_or(ActionError::UnknownAction)
    }

    async fn invoke(
        &self,
        _: &Context,
        action: String,
        arguments: Vec<Property>,
        origin: Origin,
        author: String,
    ) -> Result<Outcome, ActionError> {
        let arguments = self.check(&action, arguments)?;
        let call = Call {
            action,
            arguments,
            origin,
            author,
            locale: *self.0.locale.borrow(),
        };
        let result = self.0.provider.invoke(call).await;
        let done = result.map_err(|failure| self.fail(failure))?;
        Ok(Outcome {
            value: done.value,
            summary: done.summary,
            undo: done.undo,
        })
    }

    async fn undo(&self, _: &Context, token: u64) -> Result<String, ActionError> {
        let locale = *self.0.locale.borrow();
        let result = self.0.provider.undo(token, locale).await;
        result.map_err(|failure| self.fail(failure))
    }

    async fn set_locale(&self, _: &Context, locale: String) {
        let locale = Locale::from_tag(&locale);
        if self.0.locale.replace(locale) != locale {
            self.0.changed.notify_one();
        }
    }

    async fn reason(&self, _: &Context) -> String {
        self.0.reason.borrow().clone()
    }
}

/// The actions are offered as long as this exists.
#[must_use = "the actions disappear when this is dropped"]
pub struct Offer {
    _task: CancelOnDrop<()>,
    refresh: Rc<dyn Fn()>,
}

impl Offer {
    /// The descriptors have changed, for example the values to choose from:
    /// asks the provider again.
    pub fn refresh(&self) {
        (self.refresh)();
    }
}

/// Registers the actions with the service behind `grant`, again after each of
/// its restarts, and answers its calls.
pub fn offer<P: Provider>(startup: &Startup, grant: &str, provider: P) -> Offer {
    let service = startup.service::<Actions>(grant);
    let shared = Rc::new(Shared {
        provider,
        locale: RefCell::new(Locale::default()),
        reason: RefCell::default(),
        changed: Notify::new(),
    });
    let changed = shared.clone();
    let task = exec::spawn(async move {
        loop {
            let Ok(actions) = service.available().await else {
                warn!("the manifest does not allow this component to offer actions");
                return;
            };
            serve(&shared, &actions).await;
            time::sleep(Duration::from_millis(50)).await;
        }
    });
    Offer {
        _task: task.cancel_on_drop(),
        refresh: Rc::new(move || changed.changed.notify_one()),
    }
}

/// Until the connection to the service ends.
async fn serve<P: Provider>(
    shared: &Rc<Shared<P>>,
    actions: &synordel_contracts::actions::actions::Client,
) {
    let mut serving = None;
    loop {
        let Ok((client, end)) = synordel_contracts::pair::<ActionProvider>() else {
            return;
        };
        let handler = Handler(shared.clone());
        let task = exec::spawn(async move {
            let _ = action_provider::serve(end, handler).await;
        });
        let descriptors = shared.provider.describe(*shared.locale.borrow());
        if let Err(error) = actions.register(client, &descriptors).await {
            warn!("the actions are not accepted: {error}");
            if !error.is_disconnected() {
                // The same ones will not be accepted later either.
                actions.disconnected().await;
            }
            return;
        }
        // The former registration is replaced, its connection may end now.
        drop(serving.replace(task.cancel_on_drop()));
        let changed = shared.changed.notified();
        if let exec::Either::Second(()) = exec::select(changed, actions.disconnected()).await {
            return;
        }
    }
}
