//! What the store knows about objects that share a name, for what the user
//! is asked to allow.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::{Alike, quote, remark};
use synordel_contracts::common::ObjectId;
use synordel_contracts::storage::{ObjectInfo, Query, object_store};
use synordel_i18n::Locale;

use crate::catalogue::{COLLECTION, CONTEXT};
use crate::objects::CONTAINS;

/// Objects of one name that are compared.
const MOST: u32 = 50;

struct Known {
    info: ObjectInfo,
    collection: Option<String>,
}

impl Known {
    async fn new(store: &object_store::Client, info: ObjectInfo) -> Known {
        let mut relations = store.relations(info.id).await.unwrap_or_default();
        relations.retain(|r| r.kind == CONTAINS && r.target == info.id);
        relations.sort_by_key(|r| r.source);
        let mut collection = None;
        for relation in relations {
            match store.info(relation.source).await {
                Ok(parent) if parent.kind == COLLECTION => {
                    collection = Some(parent.name);
                    break;
                }
                _ => {}
            }
        }
        Known { info, collection }
    }

    fn alike(&self) -> Alike<'_> {
        Alike {
            id: self.info.id,
            recovery: self.info.recovery,
            collection: self.collection.as_deref(),
            created: self.info.created,
            modified: self.info.modified,
        }
    }
}

/// Others with the same name that a user could mean.
async fn twins(store: &object_store::Client, info: &ObjectInfo) -> Vec<Known> {
    let query = Query {
        text: info.name.clone(),
        include_recovery: true,
        limit: MOST,
        whole_words: true,
        ..Query::default()
    };
    let name = info.name.to_lowercase();
    let mut out = Vec::new();
    for other in store.query(&query).await.unwrap_or_default() {
        let internal =
            other.kind.starts_with("system/") && other.kind != COLLECTION && other.kind != CONTEXT;
        if other.id != info.id && !internal && other.name.to_lowercase() == name {
            out.push(Known::new(store, other).await);
        }
    }
    out
}

/// What tells the object from others of its name, `None` if there are none.
pub async fn telling(
    store: &object_store::Client,
    info: &ObjectInfo,
    locale: Locale,
) -> Option<String> {
    let others = twins(store, info).await;
    if others.is_empty() {
        return None;
    }
    let own = Known::new(store, info.clone()).await;
    let others = others.iter().map(Known::alike);
    Some(remark(&own.alike(), others, locale))
}

/// One line about an object in a list: name, place, time.
pub async fn line(store: &object_store::Client, id: ObjectId, locale: Locale) -> Option<String> {
    let info = store.info(id).await.ok()?;
    let others = twins(store, &info).await;
    let own = Known::new(store, info).await;
    let others = others.iter().map(Known::alike);
    let place = remark(&own.alike(), others, locale);
    Some(alloc::format!(
        "{} ({place})",
        quote(&own.info.name, locale)
    ))
}
