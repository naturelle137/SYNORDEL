//! An object store with fixed objects and no memory of changes. It stands in
//! for the storage service in the host tests of the component manager, which
//! open the object an application was started with.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::{ObjectId, Origin, Property};
use synordel_contracts::storage::object_store::{Access, Medium, Snapshot, Stats};
use synordel_contracts::storage::{
    DataObject, ObjectInfo, ObjectStore, Query, Relation, StoreError, Transaction, VersionId,
    VersionInfo, data_object, object_store,
};
use synordel_contracts::{ClientEnd, pair};
use synordel_rt::{Memory, Startup, exec};

/// Object `1` is a text, object `2` a picture.
pub const TEXT: ObjectId = ObjectId { bytes: [1; 16] };
pub const PICTURE: ObjectId = ObjectId { bytes: [2; 16] };

pub fn find(id: ObjectId) -> Result<ObjectInfo, StoreError> {
    let kind = match id {
        TEXT => "text/note",
        PICTURE => "image/png",
        _ => return Err(StoreError::NotFound),
    };
    Ok(ObjectInfo {
        id,
        kind: kind.into(),
        name: format!("object {}", id.bytes[0]),
        ..ObjectInfo::default()
    })
}

/// Component that provides the store.
pub async fn run(startup: Startup) {
    startup
        .serve_clients(|client| object_store::serve(client.into_end::<ObjectStore>(), Store))
        .await;
}

struct Store;

/// The capability on one object. The author is the component it was opened
/// for.
struct Object {
    id: ObjectId,
    write: bool,
    author: String,
}

impl object_store::Server for Store {
    async fn info(
        &self,
        _: &object_store::Context,
        id: ObjectId,
    ) -> Result<ObjectInfo, StoreError> {
        find(id)
    }

    async fn open(
        &self,
        _: &object_store::Context,
        id: ObjectId,
        access: Access,
        author: String,
    ) -> Result<ClientEnd<DataObject>, StoreError> {
        find(id)?;
        // What the component manager promises for a chosen object.
        if !access.read || access.delegate {
            return Err(StoreError::Invalid);
        }
        let (client, server) = pair::<DataObject>().map_err(|_| StoreError::Device)?;
        let write = access.write;
        exec::spawn(data_object::serve(server, Object { id, write, author }));
        Ok(client)
    }

    async fn create(
        &self,
        _: &object_store::Context,
        _: String,
        _: String,
        _: Vec<u8>,
        _: Vec<Property>,
        _: Origin,
        _: String,
    ) -> Result<ObjectInfo, StoreError> {
        Err(StoreError::Denied)
    }

    async fn query(
        &self,
        _: &object_store::Context,
        _: Query,
    ) -> Result<Vec<ObjectInfo>, StoreError> {
        Err(StoreError::Denied)
    }

    async fn relate(&self, _: &object_store::Context, _: Relation) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn unrelate(
        &self,
        _: &object_store::Context,
        _: ObjectId,
        _: ObjectId,
        _: String,
    ) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn relations(
        &self,
        _: &object_store::Context,
        _: ObjectId,
    ) -> Result<Vec<Relation>, StoreError> {
        Err(StoreError::Denied)
    }

    async fn set_recovery(
        &self,
        _: &object_store::Context,
        _: ObjectId,
        _: bool,
    ) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn erase(&self, _: &object_store::Context, _: ObjectId) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn begin(
        &self,
        _: &object_store::Context,
        _: Origin,
        _: String,
        _: String,
    ) -> Result<ClientEnd<Transaction>, StoreError> {
        Err(StoreError::Denied)
    }

    async fn snapshot(&self, _: &object_store::Context, _: String) -> Result<u64, StoreError> {
        Err(StoreError::Denied)
    }

    async fn snapshots(&self, _: &object_store::Context) -> Result<Vec<Snapshot>, StoreError> {
        Err(StoreError::Denied)
    }

    async fn stats(&self, _: &object_store::Context) -> Result<Stats, StoreError> {
        Err(StoreError::Denied)
    }

    async fn verify(&self, _: &object_store::Context) -> Result<u64, StoreError> {
        Err(StoreError::Denied)
    }

    async fn undo(
        &self,
        _: &object_store::Context,
        _: u64,
        _: Origin,
        _: String,
        _: String,
    ) -> Result<u64, StoreError> {
        Err(StoreError::Denied)
    }

    async fn query_at(
        &self,
        _: &object_store::Context,
        _: Query,
        _: u32,
        _: u64,
    ) -> Result<object_store::QueryAtResult, StoreError> {
        Err(StoreError::Denied)
    }

    async fn query_page(
        &self,
        _: &object_store::Context,
        _: Query,
        _: u32,
    ) -> Result<object_store::QueryPageResult, StoreError> {
        Err(StoreError::Denied)
    }

    async fn delete_snapshot(&self, _: &object_store::Context, _: u64) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn medium(&self, _: &object_store::Context) -> Medium {
        Medium::default()
    }
}

impl data_object::Server for Object {
    async fn info(&self, _: &data_object::Context) -> Result<ObjectInfo, StoreError> {
        find(self.id)
    }

    async fn read(
        &self,
        _: &data_object::Context,
        offset: u64,
        length: u32,
    ) -> Result<Vec<u8>, StoreError> {
        let content = self.author.as_bytes();
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let rest = content.get(start..).unwrap_or_default();
        Ok(rest[..rest.len().min(length as usize)].to_vec())
    }

    async fn content(
        &self,
        _: &data_object::Context,
        _: Option<VersionId>,
    ) -> Result<data_object::ContentResult, StoreError> {
        Err(StoreError::Denied)
    }

    async fn commit(
        &self,
        _: &data_object::Context,
        _: VersionId,
        _: Vec<u8>,
        _: String,
    ) -> Result<VersionInfo, StoreError> {
        Err(StoreError::Denied)
    }

    async fn content_into(
        &self,
        _: &data_object::Context,
        _: Option<VersionId>,
        _: Memory,
    ) -> Result<u64, StoreError> {
        Err(StoreError::Denied)
    }

    async fn commit_memory(
        &self,
        _: &data_object::Context,
        _: VersionId,
        _: Memory,
        _: u64,
        _: String,
    ) -> Result<VersionInfo, StoreError> {
        Err(StoreError::Denied)
    }

    /// Forgotten at once; only the right counts.
    async fn rename(&self, _: &data_object::Context, _: String) -> Result<(), StoreError> {
        match self.write {
            true => Ok(()),
            false => Err(StoreError::Denied),
        }
    }

    async fn set_property(&self, _: &data_object::Context, _: Property) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn history(&self, _: &data_object::Context) -> Result<Vec<VersionInfo>, StoreError> {
        Err(StoreError::Denied)
    }

    async fn restore(
        &self,
        _: &data_object::Context,
        _: VersionId,
    ) -> Result<VersionInfo, StoreError> {
        Err(StoreError::Denied)
    }

    async fn branch(
        &self,
        _: &data_object::Context,
        _: String,
        _: VersionId,
    ) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn switch_branch(&self, _: &data_object::Context, _: String) -> Result<(), StoreError> {
        Err(StoreError::Denied)
    }

    async fn branches(&self, _: &data_object::Context) -> Result<Vec<String>, StoreError> {
        Err(StoreError::Denied)
    }

    async fn versions(&self, _: &data_object::Context) -> Result<Vec<VersionInfo>, StoreError> {
        Err(StoreError::Denied)
    }
}
