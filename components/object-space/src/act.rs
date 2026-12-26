//! Everything that changes something: actions of the action service, and
//! changes it has no action for, which are transactions of the store. Both can
//! be taken back.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::{ActionError, Actions, Outcome};
use synordel_appkit::contracts::common::{ObjectId, Origin, Property, Value};
use synordel_appkit::contracts::storage::{ObjectStore, Relation, StoreError, transaction};
use synordel_appkit::{Explain, Link};
use synordel_i18n::Locale;
use synordel_idl::CallError;
use synordel_rt::info;

use crate::library::CONTAINS;

const AUTHOR: &str = "object-space";
pub const ERASE: &str = "object.erase";
pub const EXPORT: &str = "exchange.export";

pub fn property(name: &str, value: Value) -> Property {
    Property {
        name: name.into(),
        value,
    }
}

pub fn text(name: &str, value: &str) -> Property {
    property(name, Value::Text(value.into()))
}

/// One object, or a list of several for actions that take many.
pub fn objects(ids: &[ObjectId]) -> Property {
    let value = match ids {
        [id] => Value::Object(*id),
        _ => Value::List(ids.iter().map(|id| Value::Object(*id)).collect()),
    };
    property("object", value)
}

/// A call of the action service.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub action: String,
    pub arguments: Vec<Property>,
}

impl Call {
    pub fn new(action: &str, arguments: impl Into<Vec<Property>>) -> Call {
        Call {
            action: action.into(),
            arguments: arguments.into(),
        }
    }
}

/// How something is taken back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Undo {
    /// Token of the action service.
    Action(u64),
    /// The same for an action that has made an object. If the object was
    /// changed since, taking it back means moving it to Recovery.
    Made(u64, ObjectId),
    /// Token of the object store.
    Store(u64),
}

/// What became of a change.
#[derive(Clone, Debug)]
pub enum Done {
    Outcome {
        summary: String,
        undo: Option<Undo>,
        /// Object the action has made.
        made: Option<ObjectId>,
        /// Objects of an action that answers with several.
        found: Vec<ObjectId>,
        /// The user sees what has happened without a report.
        quiet: bool,
    },
    /// The user did not agree.
    Refused,
    /// A sentence for the user.
    Failed(String),
}

pub async fn call(link: &Link<Actions>, call: Call, locale: Locale) -> Done {
    let gone = || CallError::<ActionError>::Disconnected.explain(locale);
    let Some(actions) = link.client().await else {
        return Done::Failed(gone());
    };
    let _ = actions.set_locale(locale.language.code());
    // The desktop asks for what cannot be undone, and it happens at once then.
    let invoked = actions.invoke_when_agreed(&call.action, &call.arguments);
    match invoked.await {
        Ok(Outcome {
            value,
            summary,
            undo,
        }) => {
            info!("done: {}", call.action);
            let (made, found) = match value {
                Value::Object(id) => (Some(id), Vec::new()),
                Value::List(values) => (None, object_ids(&values)),
                _ => (None, Vec::new()),
            };
            Done::Outcome {
                summary,
                undo: match (undo, made) {
                    (0, _) => None,
                    (token, Some(id)) => Some(Undo::Made(token, id)),
                    (token, None) => Some(Undo::Action(token)),
                },
                made,
                found,
                quiet: matches!(call.action.as_str(), "object.open" | "task.open"),
            }
        }
        // The user has just said no, and knows it.
        Err(CallError::Service(ActionError::Denied))
            if call.action == ERASE || call.action == EXPORT =>
        {
            Done::Refused
        }
        Err(error @ CallError::Service(_)) => {
            let reason = actions.reason().await.unwrap_or_default();
            Done::Failed(match reason.is_empty() {
                true => error.explain(locale),
                false => reason,
            })
        }
        Err(error) => Done::Failed(error.explain(locale)),
    }
}

fn object_ids(values: &[Value]) -> Vec<ObjectId> {
    let ids = values.iter().filter_map(|value| match value {
        Value::Object(id) => Some(*id),
        _ => None,
    });
    ids.collect()
}

/// Changes in one transaction of the store, in the name of the user.
async fn change(
    link: &Link<ObjectStore>,
    summary: &str,
    changes: impl AsyncFnOnce(&transaction::Client) -> Result<(), CallError<StoreError>>,
) -> Result<u64, CallError<StoreError>> {
    let store = link.client().await.ok_or(CallError::Disconnected)?;
    let transaction = store.begin(Origin::User, AUTHOR, summary).await?;
    let transaction = transaction.into_client();
    changes(&transaction).await?;
    Ok(transaction.commit().await?.undo)
}

fn done(result: Result<u64, CallError<StoreError>>, summary: &str, locale: Locale) -> Done {
    match result {
        Ok(token) => Done::Outcome {
            summary: summary.to_string(),
            undo: (token != 0).then_some(Undo::Store(token)),
            made: None,
            found: Vec::new(),
            quiet: summary.is_empty(),
        },
        Err(error) => Done::Failed(error.explain(locale)),
    }
}

/// Places of the tiles in the field of a collection. No report: the user sees
/// where the tile is.
pub async fn arrange(
    link: &Link<ObjectStore>,
    collection: ObjectId,
    places: Property,
    locale: Locale,
) -> Done {
    let result = change(link, "", async |transaction| {
        transaction.set_property(collection, &places).await
    });
    done(result.await, "", locale)
}

/// Puts objects into a context or takes them out. The action service does the
/// same for collections.
pub async fn gather(
    link: &Link<ObjectStore>,
    context: ObjectId,
    ids: Vec<ObjectId>,
    put: bool,
    summary: String,
    locale: Locale,
) -> Done {
    let result = change(link, &summary, async |transaction| {
        for id in ids {
            if put {
                let relation = Relation {
                    source: context,
                    target: id,
                    kind: CONTAINS.into(),
                    origin: Origin::User,
                    confidence: 100,
                    time: 0,
                };
                transaction.relate(&relation).await?;
            } else {
                transaction.unrelate(context, id, CONTAINS).await?;
            }
        }
        Ok(())
    });
    done(result.await, &summary, locale)
}

/// Takes something back. Both results are sentences; an empty one says that
/// there is nothing to say.
pub async fn take_back(
    actions: &Link<Actions>,
    store: &Link<ObjectStore>,
    undo: Undo,
    locale: Locale,
) -> Result<String, String> {
    match undo {
        Undo::Action(token) => synordel_appkit::undo(actions, token, locale).await,
        Undo::Made(token, id) => {
            let result = synordel_appkit::undo(actions, token, locale).await;
            if result.is_ok() {
                return result;
            }
            let discard = Call::new("object.discard", [objects(&[id])]);
            match call(actions, discard, locale).await {
                Done::Outcome { summary, .. } => Ok(summary),
                _ => result,
            }
        }
        Undo::Store(token) => {
            let store = store.client().await;
            let store =
                store.ok_or_else(|| CallError::<StoreError>::Disconnected.explain(locale))?;
            let undone = store.undo(token, Origin::User, AUTHOR, "").await;
            undone
                .map(|_| String::new())
                .map_err(|error| error.explain(locale))
        }
    }
}
