//! Changes to objects inside a transaction. Every function checks against
//! the state in the transaction, updates all indices and notes how to undo.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::codec::{Dec, Enc, value_depth};
use crate::content::{Body, Staging};
use crate::error::{Error, Result};
use crate::io::BlockIo;
use crate::keys::{self, Key};
use crate::objects::{Object, Version, encode_properties, encode_relation};
use crate::text::{IN_CONTENT, IN_NAME, MAX_INDEXED, Terms, add_properties, add_terms};
use crate::txn::Txn;
use crate::types::*;
use crate::undo::{UndoEntry, value_sum};

pub(crate) const MAIN: &str = "main";

pub(crate) fn check(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Invalid) }
}

pub(crate) fn check_name(name: &str) -> Result<()> {
    check(name.len() <= MAX_NAME)
}

pub(crate) fn check_kind(kind: &str) -> Result<()> {
    check((1..=MAX_KIND).contains(&kind.len()) && !kind.contains(['\0', '*']))
}

pub(crate) fn check_branch(name: &str) -> Result<()> {
    check((1..=MAX_BRANCH).contains(&name.len()))
}

pub(crate) fn check_property(p: &Property) -> Result<()> {
    check(
        (1..=MAX_PROPERTY_NAME).contains(&p.name.len()) && value_depth(&p.value) <= MAX_VALUE_DEPTH,
    )
}

pub(crate) fn check_properties(properties: &[Property]) -> Result<()> {
    let mut names: Vec<&str> = properties.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    check(names.windows(2).all(|w| w[0] != w[1]))?;
    properties.iter().try_for_each(check_property)?;
    let mut e = Enc::default();
    encode_properties(&mut e, properties);
    check(e.0.len() <= MAX_PROPERTIES)
}

pub(crate) fn check_relation(r: &Relation) -> Result<()> {
    check(
        (1..=MAX_RELATION_KIND).contains(&r.kind.len())
            && r.confidence <= 100
            && r.source != r.target,
    )
}

pub(crate) fn check_cause(cause: &Cause) -> Result<()> {
    check(cause.author.len() <= MAX_NAME && cause.message.len() <= MAX_MESSAGE)
}

/// What of a new object the caller decides.
pub(crate) struct NewObject {
    pub id: ObjectId,
    pub kind: String,
    pub name: String,
    pub properties: Vec<Property>,
}

pub(crate) fn encode_terms(terms: &Terms) -> Vec<u8> {
    let mut e = Enc::default();
    e.uint(terms.len() as u64);
    for (term, places) in terms {
        e.str(term).u8(*places);
    }
    e.0
}

pub(crate) fn decode_terms(raw: &[u8]) -> Result<Terms> {
    let mut d = Dec(raw);
    let mut terms = Terms::new();
    for _ in 0..d.count()? {
        terms.insert(d.str()?, d.u8()?);
    }
    d.end()?;
    Ok(terms)
}

impl<B: BlockIo> Txn<B> {
    /// Notes an undo entry; objects created in the same transaction vanish
    /// as a whole and need no details.
    fn note(&mut self, id: ObjectId, entry: UndoEntry) {
        if !self.created.contains(&id) {
            self.undo.push(entry);
        }
    }

    /// Writes an object record and keeps the time and kind indices in step.
    async fn save(&mut self, id: ObjectId, old: Option<&Object>, new: &mut Object) -> Result<()> {
        new.touched = self.generation;
        if old.map(|o| o.modified) != Some(new.modified) {
            if let Some(old) = old {
                self.delete(&keys::recent(old.modified, &id)).await?;
            }
            self.put(&keys::recent(new.modified, &id), &[]).await?;
        }
        if old.is_none() {
            self.put(&keys::kind(&new.kind, &id), &[]).await?;
        }
        self.changed.insert(id);
        self.put_long(&keys::object(&id), &new.encode()).await
    }

    pub async fn create(
        &mut self,
        new: &NewObject,
        body: &Body,
        staging: Option<&Staging<B>>,
        cause: &Cause,
    ) -> Result<VersionId> {
        let id = new.id;
        if self.tree().object_exists(&id).await? {
            return Err(Error::Conflict);
        }
        let mut object = Object {
            recovery: false,
            modified: self.now,
            created: self.now,
            touched: self.generation,
            size: 0,
            head: VersionId([0; 32]),
            versions: 0,
            branch: MAIN.into(),
            kind: new.kind.clone(),
            name: new.name.clone(),
            properties: new.properties.clone(),
        };
        self.save(id, None, &mut object).await?;
        self.counters.objects += 1;
        self.undo.push(UndoEntry::Created { id });
        self.created.insert(id);
        self.add_version(id, MAIN, &[], body, staging, cause).await
    }

    /// Appends a version to a branch and makes it the branch's head.
    pub async fn add_version(
        &mut self,
        id: ObjectId,
        branch: &str,
        parents: &[VersionId],
        body: &Body,
        staging: Option<&Staging<B>>,
        cause: &Cause,
    ) -> Result<VersionId> {
        let old = self.tree().object(&id).await?;
        self.body_ref(body, staging).await?;
        let record = Version {
            parents: parents.to_vec(),
            generation: self.generation,
            time: self.now,
            origin: cause.origin,
            author: cause.author.clone(),
            message: cause.message.clone(),
            branch: branch.into(),
            body: body.clone(),
        }
        .encode();
        let version = Version::id(&id, &record);
        self.put_long(&keys::version(&id, &version), &record)
            .await?;
        self.put(&keys::branch(&id, branch), &version.0).await?;
        self.counters.versions += 1;
        if let Some(first) = parents.first() {
            self.note(
                id,
                UndoEntry::Head {
                    id,
                    branch: branch.into(),
                    old: *first,
                    new: version,
                },
            );
        }
        let mut new = old.clone();
        new.versions = new.versions.saturating_add(1);
        new.modified = self.now;
        if new.branch == branch {
            new.head = version;
            new.size = body.size();
        }
        self.save(id, Some(&old), &mut new).await?;
        if new.branch == branch {
            self.index(id, &new, Some(body)).await?;
        }
        Ok(version)
    }

    pub async fn commit_object(
        &mut self,
        id: ObjectId,
        base: VersionId,
        merged: &[VersionId],
        body: &Body,
        staging: Option<&Staging<B>>,
        cause: &Cause,
    ) -> Result<VersionId> {
        let object = self.tree().object(&id).await?;
        if object.head != base {
            return Err(Error::Conflict);
        }
        let mut parents = vec![base];
        for parent in merged {
            self.tree().version(&id, parent).await?;
            if !parents.contains(parent) {
                parents.push(*parent);
            }
        }
        self.add_version(id, &object.branch, &parents, body, staging, cause)
            .await
    }

    pub async fn restore(
        &mut self,
        id: ObjectId,
        version: VersionId,
        cause: &Cause,
    ) -> Result<VersionId> {
        let object = self.tree().object(&id).await?;
        let body = self.tree().version(&id, &version).await?.body;
        self.add_version(id, &object.branch, &[object.head], &body, None, cause)
            .await
    }

    pub async fn rename(&mut self, id: ObjectId, name: &str) -> Result<()> {
        let old = self.tree().object(&id).await?;
        if old.name == name {
            return Ok(());
        }
        let mut new = old.clone();
        new.name = name.into();
        new.modified = self.now;
        self.save(id, Some(&old), &mut new).await?;
        self.index(id, &new, None).await?;
        self.note(
            id,
            UndoEntry::Renamed {
                id,
                old: old.name,
                new: new.name,
            },
        );
        Ok(())
    }

    /// `Value::None` removes the property.
    pub async fn set_property(&mut self, id: ObjectId, property: &Property) -> Result<()> {
        let old = self.tree().object(&id).await?;
        let mut new = old.clone();
        let at = new.properties.iter().position(|p| p.name == property.name);
        let before = match (at, &property.value) {
            (None, Value::None) => return Ok(()),
            (Some(i), Value::None) => new.properties.remove(i).value,
            (Some(i), value) => core::mem::replace(&mut new.properties[i].value, value.clone()),
            (None, _) => {
                new.properties.push(property.clone());
                Value::None
            }
        };
        check_properties(&new.properties)?;
        new.modified = self.now;
        self.save(id, Some(&old), &mut new).await?;
        self.index(id, &new, None).await?;
        self.note(
            id,
            UndoEntry::Property {
                id,
                name: property.name.clone(),
                old: before,
                new: value_sum(&property.value),
            },
        );
        Ok(())
    }

    /// Adds a relation or replaces the one with the same ends and kind.
    pub async fn relate(&mut self, relation: &Relation) -> Result<()> {
        let mut new = relation.clone();
        if new.time == 0 {
            new.time = self.now;
        }
        let (source, target, kind) = (new.source, new.target, new.kind.clone());
        for id in [&source, &target] {
            if !self.tree().object_exists(id).await? {
                return Err(Error::NotFound);
            }
        }
        let old = self.tree().relation(&source, &kind, &target).await?;
        let key = keys::relation(keys::RELATION, &source, &kind, &target);
        self.put(&key, &encode_relation(&new)).await?;
        let key = keys::relation(keys::REVERSE, &target, &kind, &source);
        self.put(&key, &[]).await?;
        self.changed.extend([source, target]);
        self.undo.push(UndoEntry::Related {
            source,
            target,
            kind,
            old,
            new: Some(new),
        });
        Ok(())
    }

    pub async fn unrelate(&mut self, source: ObjectId, target: ObjectId, kind: &str) -> Result<()> {
        let old = self.tree().relation(&source, kind, &target).await?;
        let old = old.ok_or(Error::NotFound)?;
        self.delete(&keys::relation(keys::RELATION, &source, kind, &target))
            .await?;
        self.delete(&keys::relation(keys::REVERSE, &target, kind, &source))
            .await?;
        self.changed.extend([source, target]);
        self.undo.push(UndoEntry::Related {
            source,
            target,
            kind: kind.into(),
            old: Some(old),
            new: None,
        });
        Ok(())
    }

    /// Hides an object or brings it back. Its modification time stays.
    pub async fn set_recovery(&mut self, id: ObjectId, recovery: bool) -> Result<()> {
        let old = self.tree().object(&id).await?;
        if old.recovery == recovery {
            return Ok(());
        }
        let mut new = old.clone();
        new.recovery = recovery;
        self.save(id, Some(&old), &mut new).await?;
        self.note(
            id,
            UndoEntry::Recovery {
                id,
                old: old.recovery,
            },
        );
        Ok(())
    }

    pub async fn set_time(&mut self, id: ObjectId, time: i64) -> Result<()> {
        let old = self.tree().object(&id).await?;
        let mut new = old.clone();
        new.created = time;
        new.modified = time;
        self.save(id, Some(&old), &mut new).await
    }

    /// Starts a branch at a version and makes it the current one.
    pub async fn branch(&mut self, id: ObjectId, name: &str, at: VersionId) -> Result<()> {
        self.tree().version(&id, &at).await?;
        self.add_branch(id, name, at).await?;
        self.switch_branch(id, name).await
    }

    pub async fn add_branch(&mut self, id: ObjectId, name: &str, at: VersionId) -> Result<()> {
        if self.tree().branch_head(&id, name).await?.is_some() {
            return Err(Error::Conflict);
        }
        self.put(&keys::branch(&id, name), &at.0).await?;
        self.changed.insert(id);
        self.note(
            id,
            UndoEntry::BranchAdded {
                id,
                name: name.into(),
                at,
            },
        );
        Ok(())
    }

    /// Only for a branch without versions of its own (undo of `branch`).
    pub async fn remove_branch(&mut self, id: ObjectId, name: &str, at: VersionId) -> Result<()> {
        self.delete(&keys::branch(&id, name)).await?;
        self.changed.insert(id);
        self.note(
            id,
            UndoEntry::BranchRemoved {
                id,
                name: name.into(),
                at,
            },
        );
        Ok(())
    }

    pub async fn switch_branch(&mut self, id: ObjectId, name: &str) -> Result<()> {
        let old = self.tree().object(&id).await?;
        let head = self.tree().branch_head(&id, name).await?;
        let head = head.ok_or(Error::NotFound)?;
        if old.branch == name {
            return Ok(());
        }
        let body = self.tree().version(&id, &head).await?.body;
        let mut new = old.clone();
        new.branch = name.into();
        new.head = head;
        new.size = body.size();
        new.modified = self.now;
        self.save(id, Some(&old), &mut new).await?;
        if old.head != head {
            self.index(id, &new, Some(&body)).await?;
        }
        self.note(
            id,
            UndoEntry::Switched {
                id,
                old: old.branch,
                new: new.branch,
            },
        );
        Ok(())
    }

    /// Erases an object. It disappears at once; versions, relations and index
    /// entries are removed by the garbage collection.
    pub async fn erase(&mut self, id: ObjectId) -> Result<()> {
        let object = self.tree().object(&id).await?;
        if !object.recovery {
            return Err(Error::Denied);
        }
        self.delete_long(&keys::object(&id)).await?;
        self.delete(&keys::recent(object.modified, &id)).await?;
        self.delete(&keys::kind(&object.kind, &id)).await?;
        self.put(&Key::new(keys::ERASED).id(&id).done(), &[])
            .await?;
        self.counters.objects = self.counters.objects.saturating_sub(1);
        self.changed.insert(id);
        Ok(())
    }

    // ---- text index --------------------------------------------------------

    /// Brings the index in line with the object. Without `body` the content
    /// is unchanged and its terms are taken over.
    async fn index(&mut self, id: ObjectId, object: &Object, body: Option<&Body>) -> Result<()> {
        let key = Key::new(keys::TERMS_OF).id(&id).done();
        let old = match self.tree().get_long(&key).await? {
            Some(raw) => decode_terms(&raw)?,
            None => Terms::new(),
        };
        let mut new = Terms::new();
        add_terms(&mut new, &object.name, IN_NAME);
        add_properties(&mut new, &object.properties);
        match body {
            Some(body) if object.kind.starts_with("text/") => {
                let size = body.size().min(MAX_INDEXED as u64) as usize;
                let mut text = vec![0; size];
                match self.tree().read_body(body, 0, &mut text).await {
                    Ok(_) => add_terms(&mut new, &String::from_utf8_lossy(&text), IN_CONTENT),
                    // An old version may be damaged; the object still counts.
                    Err(Error::Corrupt) => {}
                    Err(e) => return Err(e),
                }
            }
            Some(_) => {}
            None => {
                for (term, _) in old.iter().filter(|(_, p)| **p & IN_CONTENT != 0) {
                    *new.entry(term.clone()).or_insert(0) |= IN_CONTENT;
                }
            }
        }
        if new == old {
            return Ok(());
        }
        for (term, places) in &new {
            let before = old.get(term);
            if before == Some(places) {
                continue;
            }
            let key = keys::posting(term, *places, &id);
            match before.map(|before| keys::posting(term, *before, &id)) {
                Some(old_key) if old_key != key => {
                    self.delete(&old_key).await?;
                }
                Some(_) => {}
                None => self.put(&keys::term(term), &[]).await?,
            }
            self.put(&key, &[*places]).await?;
        }
        for (term, places) in old.iter().filter(|(term, _)| !new.contains_key(*term)) {
            self.remove_posting(term, *places, &id).await?;
        }
        self.put_long(&key, &encode_terms(&new)).await
    }

    /// Removes the term itself with its last object.
    pub async fn remove_posting(&mut self, term: &str, places: u8, id: &ObjectId) -> Result<()> {
        self.delete(&keys::posting(term, places, id)).await?;
        for in_name in [true, false] {
            let prefix = keys::postings(in_name, term.as_bytes());
            if !self.tree().keys(&prefix, 1).await?.is_empty() {
                return Ok(());
            }
        }
        self.delete(&keys::term(term)).await?;
        Ok(())
    }
}
