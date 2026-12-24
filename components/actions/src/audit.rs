//! The audit log: who did what, and how to take it back.
//!
//! The entries are lines of text in objects of kind `system/audit`, 64 in
//! each. Only the newest objects are kept, so the log has a fixed size; as a
//! finished object never changes again, there are not many versions either.
//! Writing is delayed a little to put entries together, but never longer than
//! half a second, and it happens before the system goes down.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin};
use synordel_contracts::content::fetch;
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectInfo, ObjectStore, Query, StoreError, VersionId};
use synordel_rt::sync::{Mutex, Notify};
use synordel_rt::{Service, time, warn};

use crate::undo::Undo;

pub const KIND: &str = "system/audit";
const HEADER: &str = "synordel audit 1";
/// Entries in one object.
const PER_OBJECT: usize = 64;
/// Objects that are kept.
const OBJECTS: usize = 16;
/// Between an entry and its writing.
const DELAY: Duration = Duration::from_millis(500);
/// Longest summary.
const MAX_TEXT: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Names the entry and its undo; grows with time.
    pub token: u64,
    pub time: i64,
    pub holder: String,
    pub origin: Origin,
    pub action: String,
    pub summary: String,
    pub allowed: bool,
    pub undone: bool,
    /// Entries of one plan have the same.
    pub group: u64,
    pub undo: Option<Undo>,
    /// Mandates it came through, only known until the service restarts.
    pub chain: Vec<u64>,
}

#[derive(Default)]
struct Segment {
    object: Option<(ObjectId, VersionId)>,
    entries: Vec<Entry>,
    dirty: bool,
}

pub struct Audit {
    segments: RefCell<Vec<Segment>>,
    /// The log of the store is part of `segments`.
    loaded: Cell<bool>,
    last: Cell<u64>,
    changed: Notify,
    writing: Mutex<()>,
    /// Name of new objects of the log.
    name: Cell<&'static str>,
}

fn origin_text(origin: Origin) -> &'static str {
    match origin {
        Origin::User => "user",
        Origin::System => "system",
        Origin::Agent => "agent",
        Origin::Application => "application",
    }
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().take(MAX_TEXT) {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some(c) => c,
                None => break,
            },
            c => c,
        });
    }
    out
}

impl Entry {
    fn line(&self) -> String {
        let undo = self.undo.as_ref().map(Undo::text).unwrap_or_default();
        let state = match (self.allowed, self.undone) {
            (false, _) => "refused",
            (true, true) => "undone",
            (true, false) => "done",
        };
        alloc::format!(
            "{}\t{}\t{}\t{}\t{}\t{state}\t{}\t{undo}\t{}",
            self.token,
            self.time,
            origin_text(self.origin),
            escape(&self.holder),
            escape(&self.action),
            self.group,
            escape(&self.summary),
        )
    }

    fn parse(line: &str) -> Option<Entry> {
        let mut parts = line.splitn(9, '\t');
        let mut next = || parts.next();
        let token = next()?.parse().ok()?;
        let time = next()?.parse().ok()?;
        let origin = match next()? {
            "user" => Origin::User,
            "system" => Origin::System,
            "agent" => Origin::Agent,
            "application" => Origin::Application,
            _ => return None,
        };
        let holder = unescape(next()?);
        let action = unescape(next()?);
        let state = next()?;
        Some(Entry {
            token,
            time,
            holder,
            origin,
            action,
            allowed: state != "refused",
            undone: state == "undone",
            group: next()?.parse().ok()?,
            undo: Undo::parse(next()?),
            summary: unescape(next()?),
            chain: Vec::new(),
        })
    }
}

impl Segment {
    fn text(&self) -> String {
        let mut out = String::from(HEADER);
        out.push('\n');
        for entry in &self.entries {
            out.push_str(&entry.line());
            out.push('\n');
        }
        out
    }
}

impl Audit {
    pub fn new() -> Audit {
        Audit {
            segments: RefCell::default(),
            loaded: Cell::new(false),
            last: Cell::new(0),
            changed: Notify::new(),
            writing: Mutex::new(()),
            name: Cell::new("Audit"),
        }
    }

    /// In the language of the user.
    pub fn name(&self, name: &'static str) {
        self.name.set(name);
    }

    /// Adds an entry and gives it its token.
    pub fn add(&self, mut entry: Entry) -> u64 {
        // Greater than all tokens of earlier runs, without knowing them.
        let now = (time::unix_time().max(1) / 1000) as u64;
        let token = now.max(self.last.get() + 1);
        self.last.set(token);
        entry.token = token;
        if entry.group == 0 {
            entry.group = token;
        }
        let mut segments = self.segments.borrow_mut();
        if segments
            .last()
            .is_none_or(|last| last.entries.len() >= PER_OBJECT)
        {
            segments.push(Segment::default());
            // Without a store nothing makes room.
            if segments.len() > 2 * OBJECTS {
                segments.remove(0);
            }
        }
        if let Some(last) = segments.last_mut() {
            last.entries.push(entry);
            last.dirty = true;
        }
        drop(segments);
        self.changed.notify_one();
        token
    }

    pub fn find(&self, token: u64) -> Option<Entry> {
        self.select(|entry| entry.token == token, 1).pop()
    }

    /// The newest entries that `wanted` accepts, newest first.
    pub fn select(&self, wanted: impl Fn(&Entry) -> bool, limit: usize) -> Vec<Entry> {
        self.segments
            .borrow()
            .iter()
            .rev()
            .flat_map(|segment| segment.entries.iter().rev())
            .filter(|entry| wanted(entry))
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn set_undone(&self, token: u64) {
        for segment in self.segments.borrow_mut().iter_mut() {
            for entry in &mut segment.entries {
                if entry.token == token {
                    entry.undone = true;
                    segment.dirty = true;
                }
            }
        }
        self.changed.notify_one();
    }

    /// The undo of a provider that is gone leads nowhere.
    pub fn forget_provider(&self, gone: u64) {
        for segment in self.segments.borrow_mut().iter_mut() {
            for entry in &mut segment.entries {
                if matches!(entry.undo, Some(Undo::Provider { provider, .. }) if provider == gone) {
                    entry.undo = None;
                }
            }
        }
    }

    /// Reads the log of earlier runs and writes from then on.
    pub async fn keep(&self, storage: &Service<ObjectStore>) {
        loop {
            let Ok(store) = storage.available().await else {
                return;
            };
            if self.loaded.get() {
                break;
            }
            match self.load(&store).await {
                Ok(()) => break,
                Err(error) => {
                    warn!("the audit log cannot be read: {error}");
                    time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        let mut pause = DELAY;
        loop {
            self.changed.notified().await;
            time::sleep(pause).await;
            pause = match self.flush(storage).await {
                true => DELAY,
                false => {
                    // Tried again even if nothing new happens.
                    self.changed.notify_one();
                    (pause * 2).min(Duration::from_secs(30))
                }
            };
        }
    }

    async fn load(&self, store: &object_store::Client) -> Result<(), CallError<StoreError>> {
        let query = Query {
            kinds: Vec::from([KIND.into()]),
            ..Query::default()
        };
        let mut found = Vec::new();
        for object in store.query_page(&query, 0).await?.objects {
            let entries = read(store, &object).await?;
            found.push(Segment {
                object: Some((object.id, object.head)),
                entries,
                dirty: false,
            });
        }
        found.sort_by_key(|segment| segment.entries.first().map_or(0, |entry| entry.token));
        let mut segments = self.segments.borrow_mut();
        found.append(&mut segments);
        *segments = found;
        self.loaded.set(true);
        Ok(())
    }

    /// Writes what has changed; false if that did not work.
    pub async fn flush(&self, storage: &Service<ObjectStore>) -> bool {
        let _guard = self.writing.lock().await;
        if !self.loaded.get() {
            // Before the old entries are known nothing may be thrown away.
            return true;
        }
        let Ok(store) = storage.client().await else {
            return false;
        };
        match self.write(&store).await {
            Ok(()) => true,
            Err(error) => {
                warn!("the audit log cannot be written: {error}");
                false
            }
        }
    }

    async fn write(&self, store: &object_store::Client) -> Result<(), CallError<StoreError>> {
        loop {
            let next = {
                let mut segments = self.segments.borrow_mut();
                segments
                    .iter_mut()
                    .find(|segment| segment.dirty)
                    .map(|segment| {
                        segment.dirty = false;
                        let first = segment.entries.first().map_or(0, |entry| entry.token);
                        (first, segment.object, segment.text())
                    })
            };
            let Some((first, object, text)) = next else {
                break;
            };
            let result = save(store, object, &text, self.name.get()).await;
            // Segments only move; the first entry names one.
            let mut segments = self.segments.borrow_mut();
            let segment = segments
                .iter_mut()
                .find(|segment| segment.entries.first().is_some_and(|e| e.token == first));
            match result {
                Ok(info) => {
                    if let Some(segment) = segment {
                        segment.object = Some(info);
                    }
                }
                Err(error) => {
                    if let Some(segment) = segment {
                        segment.dirty = true;
                    }
                    return Err(error);
                }
            }
        }
        loop {
            let old = {
                let mut segments = self.segments.borrow_mut();
                (segments.len() > OBJECTS).then(|| segments.remove(0))
            };
            let Some(old) = old else {
                return Ok(());
            };
            if let Some((id, _)) = old.object {
                let gone = async {
                    store.set_recovery(id, true).await?;
                    store.erase(id).await
                };
                match gone.await {
                    Ok(()) | Err(CallError::Service(StoreError::NotFound)) => {}
                    Err(error) => {
                        self.segments.borrow_mut().insert(0, old);
                        return Err(error);
                    }
                }
            }
        }
    }
}

async fn read(
    store: &object_store::Client,
    object: &ObjectInfo,
) -> Result<Vec<Entry>, CallError<StoreError>> {
    let access = Access {
        read: true,
        write: false,
        delegate: false,
    };
    let opened = store.open(object.id, access, "actions").await?;
    let opened = opened.into_client();
    let (data, size) = fetch(&opened, Some(object.head), 16 << 20).await?;
    let mut bytes = alloc::vec![0; size.min(1 << 20) as usize];
    match data {
        Some(data) => data.read(0, &mut bytes).map_err(CallError::Kernel)?,
        None => bytes.clear(),
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text
        .lines()
        .filter_map(Entry::parse)
        .take(PER_OBJECT)
        .collect())
}

async fn save(
    store: &object_store::Client,
    object: Option<(ObjectId, VersionId)>,
    text: &str,
    name: &str,
) -> Result<(ObjectId, VersionId), CallError<StoreError>> {
    let create = async || {
        let origin = Origin::System;
        let made = store
            .create(KIND, name, text.as_bytes(), &[], origin, "actions")
            .await?;
        Ok((made.id, made.head))
    };
    let Some((id, mut head)) = object else {
        return create().await;
    };
    let access = Access {
        read: true,
        write: true,
        delegate: false,
    };
    let opened = match store.open(id, access, "actions").await {
        Ok(opened) => opened.into_client(),
        // Erased by somebody with the whole store.
        Err(CallError::Service(StoreError::NotFound)) => return create().await,
        Err(error) => return Err(error),
    };
    for _ in 0..3 {
        match opened.commit(head, text.as_bytes(), "").await {
            Ok(version) => return Ok((id, version.id)),
            Err(CallError::Service(StoreError::Conflict)) => head = opened.info().await?.head,
            Err(error) => return Err(error),
        }
    }
    Err(CallError::Service(StoreError::Conflict))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_back() {
        let entry = Entry {
            token: 77,
            time: -5,
            holder: "a\tb".into(),
            origin: Origin::Agent,
            action: "object.rename".into(),
            summary: "„x\\n“\nzwei".into(),
            allowed: true,
            undone: true,
            group: 77,
            undo: Some(Undo::Store(3)),
            chain: Vec::new(),
        };
        assert_eq!(Entry::parse(&entry.line()), Some(entry.clone()));
        let refused = Entry {
            allowed: false,
            undone: false,
            undo: None,
            ..entry
        };
        assert_eq!(Entry::parse(&refused.line()), Some(refused));
        for line in [
            "",
            "a",
            "1\t2\tuser",
            "1\t2\tnobody\ta\tb\tdone\t1\t\tx",
            HEADER,
        ] {
            assert_eq!(Entry::parse(line), None);
        }
    }
}
