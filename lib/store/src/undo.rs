//! Undo records: what a transaction changed, with enough of the old state to
//! restore it and enough of the new one to notice later changes.

use alloc::string::String;
use alloc::vec::Vec;

use crate::codec::{Dec, Enc};
use crate::error::{Error, Result};
use crate::io::BlockIo;
use crate::keys::{self, Key};
use crate::objects::{decode_relation, encode_relation};
use crate::page::{Sum, checksum};
use crate::txn::Txn;
use crate::types::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum UndoEntry {
    Created {
        id: ObjectId,
    },
    Renamed {
        id: ObjectId,
        old: String,
        new: String,
    },
    Property {
        id: ObjectId,
        name: String,
        old: Value,
        /// Checksum of the new value; values may be large.
        new: Sum,
    },
    Head {
        id: ObjectId,
        branch: String,
        old: VersionId,
        new: VersionId,
    },
    Recovery {
        id: ObjectId,
        old: bool,
    },
    Related {
        source: ObjectId,
        target: ObjectId,
        kind: String,
        old: Option<Relation>,
        new: Option<Relation>,
    },
    BranchAdded {
        id: ObjectId,
        name: String,
        at: VersionId,
    },
    BranchRemoved {
        id: ObjectId,
        name: String,
        at: VersionId,
    },
    Switched {
        id: ObjectId,
        old: String,
        new: String,
    },
}

pub(crate) fn value_sum(value: &Value) -> Sum {
    let mut e = Enc::default();
    e.value(value);
    checksum(&e.0)
}

fn put_relation(e: &mut Enc, r: &Option<Relation>) {
    match r {
        Some(r) => e.u8(1).bytes(&encode_relation(r)),
        None => e.u8(0),
    };
}

impl UndoEntry {
    /// Objects the entry is about.
    pub fn concerns(&self, ids: &alloc::collections::BTreeSet<ObjectId>) -> bool {
        match self {
            UndoEntry::Related { source, target, .. } => {
                ids.contains(source) || ids.contains(target)
            }
            UndoEntry::Created { id }
            | UndoEntry::Renamed { id, .. }
            | UndoEntry::Property { id, .. }
            | UndoEntry::Head { id, .. }
            | UndoEntry::Recovery { id, .. }
            | UndoEntry::BranchAdded { id, .. }
            | UndoEntry::BranchRemoved { id, .. }
            | UndoEntry::Switched { id, .. } => ids.contains(id),
        }
    }

    fn encode(&self, e: &mut Enc) {
        match self {
            UndoEntry::Created { id } => {
                e.u8(0).raw(&id.0);
            }
            UndoEntry::Renamed { id, old, new } => {
                e.u8(1).raw(&id.0).str(old).str(new);
            }
            UndoEntry::Property { id, name, old, new } => {
                e.u8(2).raw(&id.0).str(name).value(old).raw(new);
            }
            UndoEntry::Head {
                id,
                branch,
                old,
                new,
            } => {
                e.u8(3).raw(&id.0).str(branch).raw(&old.0).raw(&new.0);
            }
            UndoEntry::Recovery { id, old } => {
                e.u8(4).raw(&id.0).u8(*old as u8);
            }
            UndoEntry::Related {
                source,
                target,
                kind,
                old,
                new,
            } => {
                e.u8(5).raw(&source.0).raw(&target.0).str(kind);
                put_relation(e, old);
                put_relation(e, new);
            }
            UndoEntry::BranchAdded { id, name, at } => {
                e.u8(6).raw(&id.0).str(name).raw(&at.0);
            }
            UndoEntry::BranchRemoved { id, name, at } => {
                e.u8(7).raw(&id.0).str(name).raw(&at.0);
            }
            UndoEntry::Switched { id, old, new } => {
                e.u8(8).raw(&id.0).str(old).str(new);
            }
        }
    }

    fn decode(d: &mut Dec) -> Result<Self> {
        let tag = d.u8()?;
        let id = ObjectId(d.array()?);
        Ok(match tag {
            0 => UndoEntry::Created { id },
            1 => UndoEntry::Renamed {
                id,
                old: d.str()?,
                new: d.str()?,
            },
            2 => UndoEntry::Property {
                id,
                name: d.str()?,
                old: d.value()?,
                new: d.array()?,
            },
            3 => UndoEntry::Head {
                id,
                branch: d.str()?,
                old: VersionId(d.array()?),
                new: VersionId(d.array()?),
            },
            4 => UndoEntry::Recovery {
                id,
                old: d.u8()? != 0,
            },
            5 => {
                let target = ObjectId(d.array()?);
                let kind = d.str()?;
                let mut relation = || match d.u8()? {
                    0 => Ok(None),
                    _ => decode_relation(id, &kind, target, d.bytes()?).map(Some),
                };
                let (old, new) = (relation()?, relation()?);
                UndoEntry::Related {
                    source: id,
                    target,
                    kind,
                    old,
                    new,
                }
            }
            6 => UndoEntry::BranchAdded {
                id,
                name: d.str()?,
                at: VersionId(d.array()?),
            },
            7 => UndoEntry::BranchRemoved {
                id,
                name: d.str()?,
                at: VersionId(d.array()?),
            },
            8 => UndoEntry::Switched {
                id,
                old: d.str()?,
                new: d.str()?,
            },
            _ => return Err(Error::Corrupt),
        })
    }
}

pub(crate) fn decode_entries(raw: &[u8]) -> Result<Vec<UndoEntry>> {
    let mut d = Dec(raw);
    let mut out = Vec::new();
    while !d.0.is_empty() {
        out.push(UndoEntry::decode(&mut d)?);
    }
    Ok(out)
}

pub(crate) fn undo_key(token: u64) -> Vec<u8> {
    Key::new(keys::UNDO).u64(token).done()
}

impl<B: BlockIo> Txn<B> {
    /// Writes the undo record of this transaction and drops the oldest ones.
    /// Returns the token, 0 if nothing changed.
    pub async fn store_undo(&mut self) -> Result<u64> {
        let keep = self.inner.options.undo_records;
        if self.undo.is_empty() || keep == 0 {
            return Ok(0);
        }
        while self.counters.undo >= keep {
            let first = self.tree().keys(&[keys::UNDO], 1).await?;
            let Some(first) = first.first() else { break };
            let token = keys::u64_at(first, 1)?;
            self.delete_long(&undo_key(token)).await?;
            self.counters.undo -= 1;
        }
        let mut record = Enc::default();
        for entry in &self.undo {
            entry.encode(&mut record);
        }
        self.put_long(&undo_key(self.generation), &record.0).await?;
        self.counters.undo += 1;
        Ok(self.generation)
    }

    /// Reverts the transaction `token`. Everything it changed must still be, or
    /// be again, as it left it: several transactions can be taken back one
    /// after the other, newest first. The reversal records its own undo
    /// entries (redo).
    pub async fn revert(&mut self, token: u64, cause: &Cause) -> Result<()> {
        let raw = self.tree().get_long(&undo_key(token)).await?;
        let entries = decode_entries(&raw.ok_or(Error::NotFound)?)?;
        // Something it refers to was erased since.
        self.revert_all(token, entries, cause)
            .await
            .map_err(|e| match e {
                Error::NotFound => Error::Conflict,
                e => e,
            })
    }

    async fn revert_all(
        &mut self,
        token: u64,
        entries: Vec<UndoEntry>,
        cause: &Cause,
    ) -> Result<()> {
        self.delete_long(&undo_key(token)).await?;
        self.counters.undo = self.counters.undo.saturating_sub(1);
        for entry in &entries {
            if let UndoEntry::Created { id } = entry
                && !self.has_first_content(id, token).await?
            {
                return Err(Error::Conflict);
            }
        }
        for entry in entries.into_iter().rev() {
            self.revert_entry(entry, cause).await?;
        }
        Ok(())
    }

    /// Whether an object made in the generation `created` still has, or has
    /// again, the content it was made with. Its name, properties and relations
    /// come back with it from Recovery, so they do not matter.
    async fn has_first_content(&self, id: &ObjectId, created: u64) -> Result<bool> {
        let object = self.tree().object(id).await?;
        if object.touched == created {
            return Ok(true);
        }
        let head = self.tree().version(id, &object.head).await?;
        let mut version = head.clone();
        // The first parent is the state a version was made from.
        while version.generation > created {
            let Some(parent) = version.parents.first() else {
                break;
            };
            version = self.tree().version(id, parent).await?;
        }
        Ok(version.generation == created && version.body == head.body)
    }

    async fn revert_entry(&mut self, entry: UndoEntry, cause: &Cause) -> Result<()> {
        let unchanged = |same: bool| if same { Ok(()) } else { Err(Error::Conflict) };
        match entry {
            // Nothing is lost by undoing: the object goes to Recovery.
            UndoEntry::Created { id } => self.set_recovery(id, true).await,
            UndoEntry::Renamed { id, old, new } => {
                unchanged(self.tree().object(&id).await?.name == new)?;
                self.rename(id, &old).await
            }
            UndoEntry::Property { id, name, old, new } => {
                let object = self.tree().object(&id).await?;
                let now = object.properties.iter().find(|p| p.name == name);
                let now = now.map_or(&Value::None, |p| &p.value);
                unchanged(value_sum(now) == new)?;
                self.set_property(id, &Property { name, value: old }).await
            }
            UndoEntry::Head {
                id,
                branch,
                old,
                new,
            } => {
                let head = self.tree().branch_head(&id, &branch).await?;
                let head = head.ok_or(Error::Conflict)?;
                // Another version with the same content if later changes have
                // been taken back.
                let left = self.tree().version(&id, &new).await?.body;
                unchanged(head == new || self.tree().version(&id, &head).await?.body == left)?;
                let body = self.tree().version(&id, &old).await?.body;
                self.add_version(id, &branch, &[head], &body, None, cause)
                    .await
                    .map(drop)
            }
            UndoEntry::Recovery { id, old } => {
                unchanged(self.tree().object(&id).await?.recovery != old)?;
                self.set_recovery(id, old).await
            }
            UndoEntry::Related {
                source,
                target,
                kind,
                old,
                new,
            } => {
                let now = self.tree().relation(&source, &kind, &target).await?;
                unchanged(now == new)?;
                match old {
                    Some(old) => self.relate(&old).await,
                    None => self.unrelate(source, target, &kind).await,
                }
            }
            UndoEntry::BranchAdded { id, name, at } => {
                let head = self.tree().branch_head(&id, &name).await?;
                let current = self.tree().object(&id).await?.branch;
                unchanged(head == Some(at) && current != name)?;
                self.remove_branch(id, &name, at).await
            }
            UndoEntry::BranchRemoved { id, name, at } => self.add_branch(id, &name, at).await,
            UndoEntry::Switched { id, old, new } => {
                unchanged(self.tree().object(&id).await?.branch == new)?;
                self.switch_branch(id, &old).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn entries_round_trip() {
        let id = ObjectId([3; 16]);
        let relation = Relation {
            source: id,
            target: ObjectId([4; 16]),
            kind: "about".into(),
            origin: Origin::Agent,
            confidence: 40,
            time: 5,
        };
        let s = |s: &str| String::from(s);
        let entries = vec![
            UndoEntry::Created { id },
            UndoEntry::Renamed {
                id,
                old: s("a"),
                new: s("b"),
            },
            UndoEntry::Property {
                id,
                name: s("p"),
                old: Value::Int(4),
                new: [1; 16],
            },
            UndoEntry::Head {
                id,
                branch: s("main"),
                old: VersionId([1; 32]),
                new: VersionId([2; 32]),
            },
            UndoEntry::Recovery { id, old: true },
            UndoEntry::Related {
                source: id,
                target: ObjectId([4; 16]),
                kind: s("about"),
                old: None,
                new: Some(relation),
            },
            UndoEntry::BranchAdded {
                id,
                name: s("x"),
                at: VersionId([1; 32]),
            },
            UndoEntry::BranchRemoved {
                id,
                name: s("x"),
                at: VersionId([1; 32]),
            },
            UndoEntry::Switched {
                id,
                old: s("x"),
                new: s("y"),
            },
        ];
        let mut e = Enc::default();
        entries.iter().for_each(|entry| entry.encode(&mut e));
        assert_eq!(decode_entries(&e.0).unwrap(), entries);
    }
}
