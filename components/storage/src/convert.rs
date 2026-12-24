//! Between the types of `contracts/storage.sidl` and those of the engine.

use alloc::vec::Vec;

use synordel_contracts::common as wire;
use synordel_contracts::storage as contract;
use synordel_contracts::storage::StoreError;
use synordel_contracts::storage::object_store::Health;
use synordel_store as store;
use synordel_store::Error;

pub fn error(error: Error) -> StoreError {
    match error {
        Error::NotFound => StoreError::NotFound,
        Error::Conflict => StoreError::Conflict,
        Error::Denied => StoreError::Denied,
        Error::NoSpace => StoreError::NoSpace,
        Error::Corrupt | Error::NotAStore | Error::Unsupported => StoreError::Corrupt,
        Error::Invalid | Error::TooLarge => StoreError::Invalid,
        Error::Device => StoreError::Device,
    }
}

pub fn id(id: wire::ObjectId) -> store::ObjectId {
    store::ObjectId(id.bytes)
}

pub fn wire_id(id: store::ObjectId) -> wire::ObjectId {
    wire::ObjectId { bytes: id.0 }
}

pub fn version(version: contract::VersionId) -> store::VersionId {
    store::VersionId(version.hash.bytes)
}

pub fn wire_version(version: store::VersionId) -> contract::VersionId {
    contract::VersionId {
        hash: wire::ContentHash { bytes: version.0 },
    }
}

pub fn origin(origin: wire::Origin) -> store::Origin {
    match origin {
        wire::Origin::User => store::Origin::User,
        wire::Origin::System => store::Origin::System,
        wire::Origin::Agent => store::Origin::Agent,
        wire::Origin::Application => store::Origin::Application,
    }
}

fn wire_origin(origin: store::Origin) -> wire::Origin {
    match origin {
        store::Origin::User => wire::Origin::User,
        store::Origin::System => wire::Origin::System,
        store::Origin::Agent => wire::Origin::Agent,
        store::Origin::Application => wire::Origin::Application,
    }
}

fn value(value: wire::Value) -> store::Value {
    match value {
        wire::Value::None => store::Value::None,
        wire::Value::Bool(value) => store::Value::Bool(value),
        wire::Value::Int(value) => store::Value::Int(value),
        wire::Value::Float(value) => store::Value::Float(value),
        wire::Value::Text(value) => store::Value::Text(value),
        wire::Value::Time(value) => store::Value::Time(value),
        wire::Value::Object(value) => store::Value::Object(id(value)),
        wire::Value::Bytes(value) => store::Value::Bytes(value),
        // As deep as the message, which has a limit.
        wire::Value::List(values) => {
            store::Value::List(values.into_iter().map(self::value).collect())
        }
    }
}

fn wire_value(value: store::Value) -> wire::Value {
    match value {
        store::Value::None => wire::Value::None,
        store::Value::Bool(value) => wire::Value::Bool(value),
        store::Value::Int(value) => wire::Value::Int(value),
        store::Value::Float(value) => wire::Value::Float(value),
        store::Value::Text(value) => wire::Value::Text(value),
        store::Value::Time(value) => wire::Value::Time(value),
        store::Value::Object(value) => wire::Value::Object(wire_id(value)),
        store::Value::Bytes(value) => wire::Value::Bytes(value),
        store::Value::List(values) => {
            wire::Value::List(values.into_iter().map(wire_value).collect())
        }
    }
}

pub fn property(property: wire::Property) -> store::Property {
    store::Property {
        name: property.name,
        value: value(property.value),
    }
}

pub fn properties(properties: Vec<wire::Property>) -> Vec<store::Property> {
    properties.into_iter().map(property).collect()
}

pub fn object(info: store::ObjectInfo) -> contract::ObjectInfo {
    contract::ObjectInfo {
        id: wire_id(info.id),
        kind: info.kind,
        name: info.name,
        size: info.size,
        created: info.created,
        modified: info.modified,
        head: wire_version(info.head),
        versions: info.versions,
        branch: info.branch,
        properties: info
            .properties
            .into_iter()
            .map(|property| wire::Property {
                name: property.name,
                value: wire_value(property.value),
            })
            .collect(),
        recovery: info.recovery,
    }
}

pub fn version_info(info: store::VersionInfo) -> contract::VersionInfo {
    contract::VersionInfo {
        id: wire_version(info.id),
        parents: info.parents.into_iter().map(wire_version).collect(),
        time: info.time,
        origin: wire_origin(info.origin),
        author: info.author,
        message: info.message,
        size: info.size,
        branch: info.branch,
    }
}

pub fn relation(relation: contract::Relation) -> Result<store::Relation, StoreError> {
    Ok(store::Relation {
        source: id(relation.source),
        target: id(relation.target),
        kind: relation.kind,
        origin: origin(relation.origin),
        // More than 100 is refused by the engine.
        confidence: u8::try_from(relation.confidence).map_err(|_| StoreError::Invalid)?,
        time: relation.time,
    })
}

pub fn wire_relation(relation: store::Relation) -> contract::Relation {
    contract::Relation {
        source: wire_id(relation.source),
        target: wire_id(relation.target),
        kind: relation.kind,
        origin: wire_origin(relation.origin),
        confidence: relation.confidence.into(),
        time: relation.time,
    }
}

pub fn query(query: contract::Query) -> store::Query {
    store::Query {
        text: query.text,
        kinds: query.kinds,
        collection: query.collection.map(id),
        related_to: query.related_to.map(id),
        recovery: match query.include_recovery {
            true => store::RecoveryFilter::Include,
            false => store::RecoveryFilter::Exclude,
        },
        limit: query.limit,
        whole_words: query.whole_words,
    }
}

/// As many of `items` from the start as fit into a message; the second result
/// tells whether all of them do.
pub fn fitting<T: Clone + synordel_idl::wire::Encode>(items: Vec<T>) -> (Vec<T>, bool) {
    /// Leaves room for the header and what else is in the message.
    const ROOM: usize = synordel_rt::abi::MESSAGE_MAX_BYTES - 1024;
    let mut used = 0;
    let count = items
        .iter()
        .take_while(|item| {
            let size = synordel_idl::wire::to_bytes((*item).clone());
            used += size.map_or(ROOM, |bytes| bytes.len());
            used <= ROOM
        })
        .count();
    let all = count == items.len();
    let mut items = items;
    items.truncate(count);
    (items, all)
}

pub fn health(condition: synordel_store::Condition) -> Health {
    match condition {
        synordel_store::Condition::Sound => Health::Good,
        synordel_store::Condition::Repaired => Health::BadSector,
        synordel_store::Condition::ReadOnly => Health::ReadOnly,
    }
}
