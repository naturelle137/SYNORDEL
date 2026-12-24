//! Public data types. They mirror `contracts/storage.sidl` and
//! `contracts/common.sidl`; the storage service maps between the two.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Longest object or property name, branch or snapshot name, author, kind.
pub const MAX_NAME: usize = 1024;
pub const MAX_KIND: usize = 128;
pub const MAX_PROPERTY_NAME: usize = 255;
pub const MAX_BRANCH: usize = 128;
pub const MAX_RELATION_KIND: usize = 64;
pub const MAX_SNAPSHOT_NAME: usize = 512;
pub const MAX_MESSAGE: usize = 4096;
/// All properties of one object, encoded. An `ObjectInfo` has to fit into one
/// message of 64 KiB.
pub const MAX_PROPERTIES: usize = 40 << 10;
/// Nesting of `Value::List`.
pub const MAX_VALUE_DEPTH: usize = 16;

fn hex(bytes: &[u8], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    bytes.iter().try_for_each(|b| write!(f, "{b:02x}"))
}

fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let text = text.as_bytes();
    if text.len() != 2 * N {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = [0; N];
    for (o, pair) in out.iter_mut().zip(text.as_chunks::<2>().0) {
        *o = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(out)
}

macro_rules! identity {
    ($(#[$doc:meta])* $name:ident, $len:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub [u8; $len]);

        impl $name {
            pub fn parse(text: &str) -> Option<Self> {
                unhex(text).map(Self)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                hex(&self.0, f)
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "("))?;
                hex(&self.0[..6], f)?;
                f.write_str(")")
            }
        }
    };
}

identity!(
    /// Identity of an object: random, never reused.
    ObjectId,
    16
);
identity!(
    /// Hash over a version's content, parents and circumstances.
    VersionId,
    32
);
identity!(
    /// BLAKE3 hash of immutable content.
    ContentHash,
    32
);

/// Dynamically typed value of a property.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    /// Nanoseconds since 1970-01-01 UTC.
    Time(i64),
    Object(ObjectId),
    Bytes(Vec<u8>),
    List(Vec<Value>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Property {
    pub name: String,
    pub value: Value,
}

/// Who caused a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    User,
    System,
    Agent,
    Application,
}

/// Circumstances of a change, recorded in every version it creates.
#[derive(Clone, Debug)]
pub struct Cause {
    pub origin: Origin,
    pub author: String,
    pub message: String,
    /// Whether the change is recorded for `Store::undo`.
    pub undoable: bool,
}

impl Cause {
    pub fn new(origin: Origin, author: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            origin,
            author: author.into(),
            message: message.into(),
            undoable: true,
        }
    }

    /// For changes whose token nobody gets: only `Options::undo_records` are
    /// kept, and a useless one would push out one that somebody holds.
    pub fn without_undo(self) -> Self {
        Self {
            undoable: false,
            ..self
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectInfo {
    pub id: ObjectId,
    pub kind: String,
    pub name: String,
    pub size: u64,
    pub created: i64,
    pub modified: i64,
    pub head: VersionId,
    /// Versions on all branches.
    pub versions: u32,
    pub branch: String,
    pub properties: Vec<Property>,
    pub recovery: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VersionInfo {
    pub id: VersionId,
    pub parents: Vec<VersionId>,
    pub time: i64,
    pub origin: Origin,
    pub author: String,
    pub message: String,
    pub size: u64,
    pub branch: String,
    /// Store generation that created it.
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    pub source: ObjectId,
    pub target: ObjectId,
    pub kind: String,
    pub origin: Origin,
    /// 0..=100.
    pub confidence: u8,
    /// 0 = the time of the transaction.
    pub time: i64,
}

/// Relation kind that makes an object a collection.
pub const CONTAINS: &str = "contains";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecoveryFilter {
    #[default]
    Exclude,
    Include,
    Only,
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    /// Every word must occur in the name, a text property or the indexed
    /// content; empty = all.
    pub text: String,
    /// Exact kinds, or a group such as `text/*`; empty = all.
    pub kinds: Vec<String>,
    /// Members of this collection only.
    pub collection: Option<ObjectId>,
    /// Related to this object in any direction.
    pub related_to: Option<ObjectId>,
    pub recovery: RecoveryFilter,
    /// Words of `text` are whole words but for their endings.
    pub whole_words: bool,
    /// 0 = no limit.
    pub limit: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub objects: u64,
    pub versions: u64,
    pub chunks: u64,
    /// Bytes.
    pub capacity: u64,
    pub used: u64,
    /// Bytes saved because identical content is stored once.
    pub deduplicated: u64,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotInfo {
    /// Generation whose state it preserves; identifies the snapshot.
    pub generation: u64,
    pub name: String,
    pub time: i64,
}

/// Result of a durable transaction.
#[derive(Clone, Debug, PartialEq)]
pub struct Committed<T = ()> {
    pub value: T,
    pub generation: u64,
    /// Token for `Store::undo`; 0 = nothing to undo.
    pub undo: u64,
    /// Objects whose `ObjectInfo` or relations changed, for change events.
    pub changed: Vec<ObjectId>,
}
