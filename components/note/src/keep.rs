//! How text gets into the store.
//!
//! While the user types, the difference to the last version is written into
//! the property [`DRAFT`] of the object after a moment: that costs one small
//! transaction and leaves no version. A version follows when the user pauses,
//! at the latest after a minute and a half. Whatever ends in between, the next
//! start finds the draft and goes on from there.

use alloc::rc::Rc;
use alloc::vec;
use core::time::Duration;

use synordel_appkit::Link;
use synordel_appkit::contracts::common::{ContentHash, Property, Value};
use synordel_appkit::contracts::storage::{
    DataObject, ObjectInfo, StoreError, VersionId, data_object,
};
use synordel_idl::CallError;
use synordel_objects_ui::content::{self, Problem};
use synordel_objects_ui::difference::{self, Change};
use synordel_objects_ui::versions;
use synordel_rt::Memory;

/// Property that holds what is not a version yet.
pub const DRAFT: &str = "draft";
/// Pause after which the draft is written, and the longest time without it.
pub const JOURNAL_PAUSE: Duration = Duration::from_millis(500);
pub const JOURNAL_LIMIT: Duration = Duration::from_millis(1200);
/// Pause after which a version is made, and the longest time without one.
pub const VERSION_PAUSE: Duration = Duration::from_secs(8);
pub const VERSION_LIMIT: Duration = Duration::from_secs(90);

/// Largest text the editor takes.
pub const MAX_TEXT: u64 = 4 << 20;
/// A larger difference becomes a version at once: the properties of an object
/// have 40 KiB.
const MAX_DRAFT: usize = 20 << 10;
/// Content that fits into a message.
const MAX_MESSAGE: usize = 48 << 10;
/// Attempts while the service restarts; each waits until it is back.
const ATTEMPTS: usize = 5;

/// A version as the store has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub info: ObjectInfo,
    pub text: Rc<str>,
    /// Number of the version, counted over all branches as in the list of
    /// versions. The last one that was written may be on another branch.
    pub number: u32,
}

/// What a note is made of when it is opened.
#[derive(Clone, Debug)]
pub struct Opened {
    /// The version the text is based on.
    pub saved: Saved,
    /// Text of the user that was not a version yet.
    pub draft: Option<Rc<str>>,
    /// The object has gone on without the draft.
    pub elsewhere: Option<Saved>,
    /// There is a draft of a text that became a version: it has to go.
    pub stale: bool,
}

/// The difference between a version and the text of the user.
#[derive(Clone, Debug, PartialEq)]
struct Draft {
    base: VersionId,
    change: Change,
}

impl Draft {
    fn property(&self) -> Property {
        let Change { range, text } = &self.change;
        Property {
            name: DRAFT.into(),
            value: Value::List(vec![
                Value::Bytes(self.base.hash.bytes.to_vec()),
                Value::Int(range.start as i64),
                Value::Int(range.end as i64),
                Value::Text(text.clone()),
            ]),
        }
    }

    fn of(info: &ObjectInfo) -> Option<Draft> {
        let property = info.properties.iter().find(|p| p.name == DRAFT)?;
        let Value::List(parts) = &property.value else {
            return None;
        };
        let [
            Value::Bytes(base),
            Value::Int(start),
            Value::Int(end),
            Value::Text(text),
        ] = parts.as_slice()
        else {
            return None;
        };
        Some(Draft {
            base: VersionId {
                hash: ContentHash {
                    bytes: base.as_slice().try_into().ok()?,
                },
            },
            change: Change {
                range: usize::try_from(*start).ok()?..usize::try_from(*end).ok()?,
                text: text.clone(),
            },
        })
    }
}

async fn version(object: &data_object::Client, id: VersionId) -> Result<Rc<str>, Problem> {
    let text = content::text(object, Some(id), MAX_TEXT).await?;
    Ok(text.into())
}

/// The object as it is now.
pub async fn current(object: &data_object::Client) -> Result<Saved, Problem> {
    let info = object.info().await?;
    let text = version(object, info.head).await?;
    numbered(object, info, text).await
}

async fn numbered(
    object: &data_object::Client,
    info: ObjectInfo,
    text: Rc<str>,
) -> Result<Saved, Problem> {
    let all = object.versions().await?;
    let number = versions::number(&info, &all, info.head);
    Ok(Saved { info, text, number })
}

pub async fn open(object: &data_object::Client) -> Result<Opened, Problem> {
    let now = current(object).await?;
    let clean = |saved| Opened {
        saved,
        draft: None,
        elsewhere: None,
        stale: false,
    };
    let Some(draft) = Draft::of(&now.info) else {
        return Ok(clean(now));
    };
    let base = if draft.base == now.info.head {
        now.text.clone()
    } else {
        // The version may be gone; then the new text itself is all there is.
        version(object, draft.base).await.unwrap_or_default()
    };
    let Some(text) = difference::apply(&base, &draft.change) else {
        return Ok(clean(now));
    };
    if *text == *now.text || is_version(object, draft.base, &text).await? {
        // It had become a version, only the draft was still there. Left
        // alone it would later pass for something the user has not saved.
        return Ok(Opened {
            stale: true,
            ..clean(now)
        });
    }
    if draft.base == now.info.head {
        return Ok(Opened {
            saved: now,
            draft: Some(text.into()),
            elsewhere: None,
            stale: false,
        });
    }
    let info = ObjectInfo {
        head: draft.base,
        ..now.info.clone()
    };
    Ok(Opened {
        saved: numbered(object, info, base).await?,
        draft: Some(text.into()),
        elsewhere: Some(now),
        stale: false,
    })
}

/// Whether a version written after `base` has exactly this text.
async fn is_version(
    object: &data_object::Client,
    base: VersionId,
    text: &str,
) -> Result<bool, Problem> {
    // The newest first.
    let all = object.versions().await?;
    let later = all.iter().take_while(|version| version.id != base);
    for candidate in later.filter(|version| version.size == text.len() as u64) {
        if let Ok(other) = version(object, candidate.id).await
            && *other == *text
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn no_draft() -> Property {
    Property {
        name: DRAFT.into(),
        value: Value::None,
    }
}

async fn client(link: &Link<DataObject>) -> Result<data_object::Client, Problem> {
    let client = link.client().await;
    client.ok_or(Problem::Store(CallError::Disconnected))
}

/// Whether the answer is unknown because the service has ended.
fn is_gone<T>(result: &Result<T, CallError<StoreError>>) -> bool {
    matches!(result, Err(error) if error.is_disconnected())
}

/// Writes what `text` has more than `base`, or takes the draft away if it has
/// nothing. False: the difference is too large for a draft.
pub async fn journal(link: &Link<DataObject>, base: &Saved, text: &str) -> Result<bool, Problem> {
    let property = match difference::change(&base.text, text) {
        Some(change) if change.text.len() > MAX_DRAFT => return Ok(false),
        Some(change) => Draft {
            base: base.info.head,
            change,
        }
        .property(),
        None => no_draft(),
    };
    let mut attempts = 0;
    loop {
        attempts += 1;
        let result = client(link).await?.set_property(&property).await;
        if is_gone(&result) && attempts < ATTEMPTS {
            // Written twice it is the same.
            continue;
        }
        result?;
        return Ok(true);
    }
}

/// What became of a version.
#[derive(Clone, Debug)]
pub enum Kept {
    Version(Saved),
    /// Somebody else has changed the object before.
    Elsewhere(Saved),
}

/// Makes `text` the version after `base`. An unclear end of the service is
/// cleared up: either the version is there or it is written again.
pub async fn commit(
    link: &Link<DataObject>,
    base: &Saved,
    text: Rc<str>,
    message: &str,
) -> Result<Kept, Problem> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let object = client(link).await?;
        let head = base.info.head;
        let result = if text.len() <= MAX_MESSAGE {
            object.commit(head, text.as_bytes(), message).await
        } else {
            let memory = Memory::create_committed(text.len())
                .and_then(|memory| memory.write(0, text.as_bytes()).map(|()| memory));
            let memory = memory.map_err(|_| Problem::TooLarge)?;
            let size = text.len() as u64;
            object.commit_memory(head, memory, size, message).await
        };
        if is_gone(&result) && attempts < ATTEMPTS {
            continue;
        }
        match result {
            Ok(_) => {}
            Err(CallError::Service(StoreError::Conflict | StoreError::Device)) => {
                let now = current(&object).await?;
                if *now.text != *text {
                    if now.info.head == head {
                        return Err(Problem::Store(CallError::Service(StoreError::Device)));
                    }
                    return Ok(Kept::Elsewhere(now));
                }
                // It is there: a former attempt has reached the store.
            }
            Err(error) => return Err(error.into()),
        }
        // What was typed meanwhile is in the next draft. A draft that stays
        // holds this text, so `open` knows it.
        let _ = object.set_property(&no_draft()).await;
        let info = object.info().await?;
        // Nothing is newer than what was written just now.
        let number = info.versions;
        return Ok(Kept::Version(Saved { info, text, number }));
    }
}

/// [`commit`] of the text of the user. Unless `drafted` says that the draft
/// holds exactly this text, it is written first: if it cannot be removed after
/// the version, it must not be an older one.
pub async fn commit_own(
    link: &Link<DataObject>,
    base: &Saved,
    text: Rc<str>,
    message: &str,
    drafted: bool,
) -> Result<Kept, Problem> {
    if !drafted {
        // Without a draft the version is still worth trying.
        let _ = journal(link, base, &text).await;
    }
    commit(link, base, text, message).await
}

/// Goes back to an old version by a new one with its content.
pub async fn restore(
    link: &Link<DataObject>,
    old: VersionId,
    message: &str,
) -> Result<Saved, Problem> {
    let object = client(link).await?;
    let text = version(&object, old).await?;
    // Not `DataObject.restore`, which gives the new version no message.
    let info = object.info().await?;
    let base = Saved {
        number: info.versions,
        info,
        text: text.clone(),
    };
    match commit(link, &base, text, message).await? {
        Kept::Version(saved) => Ok(saved),
        Kept::Elsewhere(_) => Err(Problem::Store(CallError::Service(StoreError::Conflict))),
    }
}

/// Starts a branch at a version, or goes to one that is there.
pub async fn branch(
    link: &Link<DataObject>,
    name: &str,
    version: Option<VersionId>,
) -> Result<Saved, Problem> {
    let object = client(link).await?;
    match version {
        Some(version) => object.branch(name, version).await?,
        None => object.switch_branch(name).await?,
    }
    current(&object).await
}

/// Takes the version of somebody else, with the own text kept as a version
/// before it.
pub async fn adopt(
    link: &Link<DataObject>,
    theirs: &Saved,
    ours: Rc<str>,
    (message, taken): (&str, &str),
) -> Result<Kept, Problem> {
    // The draft, if any, is one of the version before theirs.
    match commit_own(link, theirs, ours, message, false).await? {
        Kept::Version(_) => {
            let saved = restore(link, theirs.info.head, taken).await?;
            Ok(Kept::Version(saved))
        }
        other => Ok(other),
    }
}

pub async fn rename(link: &Link<DataObject>, name: &str) -> Result<(), Problem> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let result = client(link).await?.rename(name).await;
        if is_gone(&result) && attempts < ATTEMPTS {
            continue;
        }
        return Ok(result?);
    }
}

/// Name of a new note until it gets one, in all languages.
const UNNAMED: [&str; 2] = ["Neue Notiz", "New note"];

pub fn is_unnamed(name: &str) -> bool {
    UNNAMED.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_survives_as_a_property() {
        let draft = Draft {
            base: VersionId {
                hash: ContentHash { bytes: [7; 32] },
            },
            change: Change {
                range: 3..9,
                text: "Größe".into(),
            },
        };
        let info = |value| ObjectInfo {
            properties: vec![Property {
                name: DRAFT.into(),
                value,
            }],
            ..ObjectInfo::default()
        };
        assert_eq!(Draft::of(&info(draft.property().value)), Some(draft));
        for value in [
            Value::Int(4),
            Value::List(vec![]),
            Value::List(vec![
                Value::Bytes(vec![1; 5]),
                Value::Int(0),
                Value::Int(0),
                Value::Text("x".into()),
            ]),
            Value::List(vec![
                Value::Bytes(vec![1; 32]),
                Value::Int(-1),
                Value::Int(0),
                Value::Text("x".into()),
            ]),
        ] {
            assert_eq!(Draft::of(&info(value)), None);
        }
    }
}
