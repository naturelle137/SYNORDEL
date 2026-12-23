//! Everything the store has, as far as views need it: the information about
//! all objects and the members of all collections. It is read once and then
//! follows the events of the store.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::storage::object_store::{Client, Event, Medium};
use synordel_appkit::contracts::storage::{ObjectInfo, Query, StoreError};
use synordel_idl::CallError;
use synordel_rt::time::{sleep, timeout};
use synordel_rt::warn;

pub const COLLECTION: &str = "system/collection";
pub const CONTEXT: &str = "system/context";
pub const CONTAINS: &str = "contains";

/// Changes of one action come together; one look at all of them is enough.
const TOGETHER: Duration = Duration::from_millis(12);
const RETRY: Duration = Duration::from_secs(2);

type Reply<T> = Result<T, CallError<StoreError>>;

/// Whether objects of this kind have members.
pub fn is_container(kind: &str) -> bool {
    kind == COLLECTION || kind == CONTEXT
}

/// Objects components keep for themselves, such as the configuration and the
/// log of actions. Shown only where the user asks for them.
pub fn is_internal(kind: &str) -> bool {
    kind.starts_with("console/") || (kind.starts_with("system/") && !is_container(kind))
}

#[derive(Clone, Debug, Default)]
pub struct Library {
    pub objects: BTreeMap<ObjectId, Rc<ObjectInfo>>,
    /// Newest first, as the store orders them.
    pub members: BTreeMap<ObjectId, Rc<Vec<ObjectId>>>,
}

impl Library {
    pub fn get(&self, id: &ObjectId) -> Option<&Rc<ObjectInfo>> {
        self.objects.get(id)
    }

    pub fn members(&self, id: &ObjectId) -> &[ObjectId] {
        self.members
            .get(id)
            .map_or(&[], |members| members.as_slice())
    }

    /// Members that are not in Recovery.
    pub fn present(&self, id: &ObjectId) -> impl Iterator<Item = &Rc<ObjectInfo>> {
        let members = self.members(id).iter();
        members
            .filter_map(|id| self.get(id))
            .filter(|o| !o.recovery)
    }

    /// Collections and contexts the object lies in.
    pub fn parents(&self, id: &ObjectId) -> Vec<&Rc<ObjectInfo>> {
        let holds = self
            .members
            .iter()
            .filter(|(_, members)| members.contains(id));
        let parents = holds.filter_map(|(parent, _)| self.get(parent));
        parents.filter(|parent| !parent.recovery).collect()
    }

    /// Whether `inner` is `outer` or lies in it, however deep.
    pub fn lies_in(&self, inner: &ObjectId, outer: &ObjectId) -> bool {
        let mut open = Vec::from([*outer]);
        let mut seen = BTreeSet::new();
        while let Some(next) = open.pop() {
            if next == *inner {
                return true;
            }
            if seen.insert(next) {
                open.extend(self.members(&next));
            }
        }
        false
    }
}

async fn all(store: &Client, query: &Query) -> Reply<Vec<ObjectInfo>> {
    let mut found = Vec::new();
    loop {
        let page = store.query_page(query, found.len() as u32).await?;
        let empty = page.objects.is_empty();
        found.extend(page.objects);
        if !page.more || empty {
            return Ok(found);
        }
    }
}

async fn read_members(store: &Client, id: ObjectId) -> Reply<Rc<Vec<ObjectId>>> {
    let query = Query {
        collection: Some(id),
        include_recovery: true,
        ..Query::default()
    };
    let members = all(store, &query).await?;
    Ok(Rc::new(members.into_iter().map(|info| info.id).collect()))
}

async fn read(store: &Client) -> Reply<Library> {
    let query = Query {
        include_recovery: true,
        ..Query::default()
    };
    let mut library = Library::default();
    for info in all(store, &query).await? {
        library.objects.insert(info.id, Rc::new(info));
    }
    let containers: Vec<ObjectId> = library
        .objects
        .values()
        .filter(|info| is_container(&info.kind))
        .map(|info| info.id)
        .collect();
    for id in containers {
        library.members.insert(id, read_members(store, id).await?);
    }
    Ok(library)
}

async fn refresh(store: &Client, library: &mut Library, changed: &BTreeSet<ObjectId>) -> Reply<()> {
    for id in changed {
        match store.info(*id).await {
            Ok(info) => {
                if is_container(&info.kind) {
                    let members = read_members(store, *id).await?;
                    library.members.insert(*id, members);
                }
                library.objects.insert(*id, Rc::new(info));
            }
            Err(CallError::Service(StoreError::NotFound)) => {
                library.objects.remove(id);
                library.members.remove(id);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// What a report is about: `None` = everything may be different.
pub type Changed = Option<Rc<BTreeSet<ObjectId>>>;

/// Reports the library now and after every change, until the store ends.
pub async fn follow(store: Client, report: impl Fn(Rc<Library>, Changed), medium: impl Fn(Medium)) {
    let mut events = store.events();
    if let Ok(found) = store.medium().await {
        medium(found);
    }
    'read: loop {
        let mut library = match read(&store).await {
            Ok(library) => library,
            Err(error) if error.is_disconnected() => return,
            Err(error) => {
                warn!("the objects cannot be read: {error}");
                sleep(RETRY).await;
                continue;
            }
        };
        report(Rc::new(library.clone()), None);
        loop {
            let Some(Event::Changed { id, .. }) = events.next().await else {
                return;
            };
            let mut changed = BTreeSet::from([id]);
            // The rest of the same change.
            let rest = async {
                while let Some(Event::Changed { id, .. }) = events.next().await {
                    changed.insert(id);
                }
            };
            let _ = timeout(TOGETHER, rest).await;
            if changed.contains(&ObjectId::default()) {
                // Events are missing.
                continue 'read;
            }
            match refresh(&store, &mut library, &changed).await {
                Ok(()) => report(Rc::new(library.clone()), Some(Rc::new(changed))),
                Err(error) if error.is_disconnected() => return,
                Err(error) => {
                    warn!("a change cannot be read: {error}");
                    sleep(RETRY).await;
                    continue 'read;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collections_in_circles() {
        let id = |n: u8| ObjectId { bytes: [n; 16] };
        let mut library = Library::default();
        for (outer, inner) in [(1, 2), (2, 3), (3, 1)] {
            library
                .members
                .insert(id(outer), Rc::new(Vec::from([id(inner)])));
        }
        assert!(library.lies_in(&id(3), &id(1)));
        assert!(library.lies_in(&id(1), &id(1)));
        assert!(!library.lies_in(&id(9), &id(1)));
    }
}
