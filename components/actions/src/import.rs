//! `exchange.import`: files of the folder of the host become objects.
//!
//! One import is one step: everything that fits into a transaction is made by
//! it. Larger content is written to objects that wait in Recovery, which the
//! same transaction brings out, so that taking it back puts them there again.
//! Nothing of this is read by the component that talks to the host.
//!
//! The side files of an export (`side`) give their files back the name, kind,
//! tags and times they had, and bring collections and relations with them.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::Failure;
use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::content::{fetch, query_all};
use synordel_contracts::exchange::Exchange;
use synordel_contracts::exchange::ExchangeError;
use synordel_contracts::exchange::exchange::{self, Problem, SharedFile};
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectInfo, ObjectStore, Query, Relation, StoreError};
use synordel_contracts::{CallError, IMPORT_MARK, import_mark};
use synordel_rt::sync::Mutex;
use synordel_rt::{Memory, Rights, Service, info};

use crate::call::{Call, Done};
use crate::catalogue::NOTE;
use crate::objects::place;
use crate::restore::{CONTAINS, Sides, closes_circle, is_container};
use crate::side::{self, Entry};
use crate::undo::Undo;

pub use synordel_contracts::LARGEST_IMPORT as LARGEST;
/// Largest text that becomes a note: the note application opens no more.
const LARGEST_NOTE: u64 = 4 << 20;
/// Content that goes into the transaction inside of a message.
const INLINE: usize = 32 << 10;
/// All of it together; the store allows one component 16 MiB.
const ALL_INLINE: usize = 4 << 20;
/// Name of the folder on the host, as `scripts/synordel-vm` makes it.
pub const FOLDER: &str = "Synordel-Austausch";

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG: &[u8] = b"\xff\xd8\xff";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Pictures,
    Texts,
    Others,
}

fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let found = name.rsplit_once('.').map(|(_, ending)| ending);
    found.unwrap_or("").to_lowercase()
}

/// What a file is by its name; decides which files "all pictures" are.
pub fn group(path: &str) -> Group {
    match extension(path).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" => {
            Group::Pictures
        }
        "txt" | "text" | "md" | "markdown" => Group::Texts,
        _ => Group::Others,
    }
}

/// Kind of the object, and the content it gets: a note has lines that end like
/// those the system writes, everything else stays as it is.
pub fn read_as(path: &str, mut content: Vec<u8>) -> (&'static str, Vec<u8>) {
    if content.starts_with(PNG) {
        return ("image/png", content);
    }
    if content.starts_with(JPEG) {
        return ("image/jpeg", content);
    }
    let text = group(path) == Group::Texts
        && content.len() as u64 <= LARGEST_NOTE
        && !content.contains(&0)
        && core::str::from_utf8(&content).is_ok();
    if text {
        let mut out = Vec::with_capacity(content.len());
        let plain = content
            .strip_prefix("\u{feff}".as_bytes())
            .unwrap_or(&content);
        let mut bytes = plain.iter().peekable();
        while let Some(&byte) = bytes.next() {
            if byte != b'\r' || bytes.peek() != Some(&&b'\n') {
                out.push(byte);
            }
        }
        content = out;
        return (NOTE, content);
    }
    let kind = match extension(path).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    };
    (kind, content)
}

/// Why a file was left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Left {
    Gone,
    Unreadable,
    TooLarge,
    Name,
    Link,
    Special,
    Space,
}

fn left_of(problem: Problem) -> Option<Left> {
    Some(match problem {
        Problem::None => return None,
        Problem::Link => Left::Link,
        Problem::Special => Left::Special,
        Problem::Name => Left::Name,
        Problem::Unreadable => Left::Unreadable,
    })
}

/// The files a call is about.
struct Wanted {
    files: Vec<SharedFile>,
    /// Named in the call, but not there.
    gone: Vec<String>,
    /// Marked in the call, but not there: nothing is known of their names.
    unmarked: usize,
    /// All side files of the folder.
    sides: Vec<SharedFile>,
    /// The call names files.
    chosen: bool,
}

/// An object that the transaction makes or brings out.
struct New {
    name: String,
    kind: String,
    time: i64,
    source: String,
    content: Content,
    /// Tags and further properties of a side file.
    properties: Vec<Property>,
}

/// One end of a relation that an import brings back.
#[derive(Clone, Copy, PartialEq)]
enum End {
    /// Index of the new object.
    New(usize),
    There(ObjectId),
}

enum Content {
    Inline(Vec<u8>),
    /// Already in the store, in Recovery.
    Made(ObjectId),
}

/// The objects there are, to notice content that is here already.
struct Known {
    /// With name and kind.
    by_size: BTreeMap<u64, Vec<(ObjectId, String, String)>>,
    /// Those of containers, by name, kind and time of creation.
    containers: BTreeMap<(String, String, i64), ObjectId>,
    hashes: BTreeMap<ObjectId, Option<[u8; 32]>>,
    /// Content of this import.
    new: BTreeSet<([u8; 32], u64)>,
}

impl Known {
    async fn read(store: &object_store::Client) -> Result<Known, CallError<StoreError>> {
        let all: Vec<ObjectInfo> = query_all(store, &Query::default(), usize::MAX).await?;
        let mut by_size: BTreeMap<u64, Vec<_>> = BTreeMap::new();
        let mut containers = BTreeMap::new();
        for info in all {
            let own = info.kind.starts_with("system/") || info.kind.starts_with("console/");
            if info.recovery {
                continue;
            }
            // Music that came as a file of no kind, before there was a player,
            // does not count: imported again it can be played.
            let silent = info.kind == "application/octet-stream"
                && read_as(&info.name, Vec::new()).0.starts_with("audio/");
            if is_container(&info.kind) {
                containers.insert((info.name, info.kind, info.created), info.id);
            } else if !own && !silent {
                let found = (info.id, info.name, info.kind);
                by_size.entry(info.size).or_default().push(found);
            }
        }
        Ok(Known {
            by_size,
            containers,
            hashes: BTreeMap::new(),
            new: BTreeSet::new(),
        })
    }

    /// The collection a side file means: the very one, or the one an earlier
    /// import has made of it.
    async fn container(&self, store: &object_store::Client, entry: &Entry) -> Option<ObjectId> {
        let same = |info: &ObjectInfo| {
            !info.recovery && info.kind == entry.kind && info.name == entry.name
        };
        match store.info(entry.id).await {
            Ok(info) if same(&info) => Some(info.id),
            _ => {
                let key = (entry.name.clone(), entry.kind.clone(), entry.created);
                self.containers.get(&key).copied()
            }
        }
    }

    /// An object with exactly this content, with `named` also of this name and
    /// kind.
    async fn find(
        &mut self,
        store: &object_store::Client,
        author: &str,
        hash: [u8; 32],
        size: u64,
        named: Option<(&str, &str)>,
    ) -> Option<ObjectId> {
        for (id, name, kind) in self.by_size.get(&size)? {
            let id = *id;
            if named.is_some_and(|wanted| wanted != (name.as_str(), kind.as_str())) {
                continue;
            }
            let found = match self.hashes.get(&id) {
                Some(found) => *found,
                None => {
                    let found = hash_of(store, author, id).await;
                    self.hashes.insert(id, found);
                    found
                }
            };
            if found == Some(hash) {
                return Some(id);
            }
        }
        None
    }
}

async fn hash_of(store: &object_store::Client, author: &str, id: ObjectId) -> Option<[u8; 32]> {
    let access = Access {
        read: true,
        write: false,
        delegate: false,
    };
    let object = store.open(id, access, author).await.ok()?.into_client();
    let (memory, size) = fetch(&object, None, LARGEST).await.ok()?;
    let content = copy(&memory?, size)?;
    Some(*blake3::hash(&content).as_bytes())
}

fn copy(memory: &Memory, size: u64) -> Option<Vec<u8>> {
    let size = usize::try_from(size).ok()?;
    let mut content = Vec::new();
    content.try_reserve_exact(size).ok()?;
    content.resize(size, 0);
    memory.read(0, &mut content).ok()?;
    Some(content)
}

fn filled(content: &[u8]) -> Option<Memory> {
    let memory = Memory::create(content.len().max(1)).ok()?;
    memory.write(0, content).ok()?;
    Some(memory)
}

pub struct Import {
    pub storage: Rc<Service<ObjectStore>>,
    pub exchange: Rc<Service<Exchange>>,
    /// Two imports at once would not see each other's objects.
    pub one: Mutex<()>,
}

impl Import {
    async fn folder(&self, call: &Call) -> Result<exchange::Client, Failure> {
        let client = self.exchange.client().await;
        client.map_err(|_| Failure::failed(call.texts().exchange_missing()))
    }

    fn refused(&self, call: &Call, error: CallError<ExchangeError>) -> Failure {
        let texts = call.texts();
        Failure::failed(match error {
            CallError::Service(ExchangeError::NoFolder) => texts.exchange_missing(),
            _ => texts.exchange_broken(),
        })
    }

    async fn wanted(&self, call: &Call, folder: &exchange::Client) -> Result<Wanted, Failure> {
        let mut all = Vec::new();
        loop {
            let page = folder.list(all.len() as u32).await;
            let page = page.map_err(|error| self.refused(call, error))?;
            let more = page.more && !page.files.is_empty();
            all.extend(page.files);
            if !more {
                break;
            }
        }
        let named: Vec<&str> = match call.arguments.get("files") {
            Some(Value::Text(one)) => Vec::from([one.as_str()]),
            Some(Value::List(many)) => many
                .iter()
                .filter_map(|value| match value {
                    Value::Text(one) => Some(one.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let only = match call.arguments.text("kind") {
            Some("pictures") => Some(Group::Pictures),
            Some("texts") => Some(Group::Texts),
            _ => None,
        };
        let marks = match call.arguments.get("marks") {
            Some(Value::Bytes(marks)) if marks.len().is_multiple_of(IMPORT_MARK) => Some(marks),
            None => None,
            Some(_) => return Err(Failure::arguments(call.texts().exchange_marks())),
        };
        let sides = all
            .iter()
            .filter(|file| is_side(&file.path))
            .cloned()
            .collect();
        let chosen = !named.is_empty() || marks.is_some();
        let mut gone = Vec::new();
        let mut unmarked = 0;
        // Marks choose even if there are none: they never mean "all".
        if chosen {
            let there: BTreeSet<&str> = all.iter().map(|file| file.path.as_str()).collect();
            let missing = named.iter().filter(|path| !there.contains(*path));
            gone.extend(missing.map(|path| String::from(*path)));
            let named: BTreeSet<&str> = named.into_iter().collect();
            let marks = marks.map_or(&[][..], Vec::as_slice);
            let mut marked: BTreeSet<&[u8; IMPORT_MARK]> = marks.as_chunks().0.iter().collect();
            all.retain(|file| {
                let by_mark = marked.remove(&import_mark(&file.path));
                by_mark || named.contains(file.path.as_str())
            });
            unmarked = marked.len();
        }
        all.retain(|file| only.is_none_or(|only| group(&file.path) == only));
        Ok(Wanted {
            files: all,
            gone,
            unmarked,
            sides,
            chosen,
        })
    }

    /// What would happen: how many files, and how large they are.
    pub async fn preview(&self, call: &Call) -> Result<String, Failure> {
        let folder = self.folder(call).await?;
        let wanted = self.wanted(call, &folder).await?;
        let fitting = wanted
            .files
            .iter()
            .filter(|file| file.problem == Problem::None && file.size <= LARGEST)
            .filter(|file| !is_side(&file.path));
        let (count, size) =
            fitting.fold((0, 0), |(count, size), file| (count + 1, size + file.size));
        let texts = call.texts();
        Ok(match count {
            0 => texts.exchange_nothing(FOLDER),
            _ => texts.exchange_preview(count, FOLDER, call.locale.size(size)),
        })
    }

    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        let _one = self.one.lock().await;
        let texts = call.texts();
        let storage = || Failure::failed(texts.problem_storage());
        let folder = self.folder(call).await?;
        let wanted = self.wanted(call, &folder).await?;
        let store = self.storage.client().await.map_err(|_| storage())?;
        let mut known = Known::read(&store)
            .await
            .map_err(|error| call.failure(error))?;

        let mut left: BTreeMap<Left, Vec<String>> = BTreeMap::new();
        for path in wanted.gone {
            left.entry(Left::Gone).or_default().push(path);
        }
        // A file without a name; only its number is reported.
        for _ in 0..wanted.unmarked {
            left.entry(Left::Gone).or_default().push(String::new());
        }
        let sides = self.sides(call, &folder, &wanted.sides).await;
        // What the former ids of the side files are now.
        let mut ends: BTreeMap<ObjectId, End> = BTreeMap::new();
        let mut new: Vec<New> = Vec::new();
        // Objects that have the content already, and the files they stand for.
        let (mut there, mut double) = (Vec::new(), Vec::new());
        let (mut inline, mut size) = (0, 0);
        let described = |file: &SharedFile| sides.1.contains(&file.path);
        let mut files: Vec<&SharedFile> = wanted
            .files
            .iter()
            .filter(|file| !described(file))
            .collect();
        // An object that was renamed between two exports is in two files: the
        // later one is taken first and stands for it.
        files.sort_by_key(|file| sides.0.age(&file.path));
        for file in files {
            let entry = sides.0.entry(&file.path);
            // The same object in a second folder.
            if entry.is_some_and(|entry| ends.contains_key(&entry.id)) {
                continue;
            }
            let taken = match self.take(call, &folder, file).await {
                Ok(taken) => taken,
                Err(why) => {
                    left.entry(why).or_default().push(file.path.clone());
                    continue;
                }
            };
            let (kind, content) = match entry {
                // A note that was edited on the PC ends its lines like ours.
                Some(entry) if entry.kind == NOTE && taken.len() as u64 != entry.size => {
                    let (kind, content) = read_as("a.txt", taken);
                    (String::from(kind), content)
                }
                Some(entry) => (entry.kind.clone(), taken),
                None => {
                    let (kind, content) = read_as(&file.path, taken);
                    (String::from(kind), content)
                }
            };
            let hash = *blake3::hash(&content).as_bytes();
            let length = content.len() as u64;
            let named = entry.map(|entry| (entry.name.as_str(), kind.as_str()));
            if let Some(id) = known.find(&store, &call.author, hash, length, named).await {
                if !there.contains(&id) {
                    there.push(id);
                }
                if let Some(entry) = entry {
                    ends.insert(entry.id, End::There(id));
                }
                double.push(file.path.clone());
                continue;
            }
            // Two objects of a side file may hold the same.
            if entry.is_none() && !known.new.insert((hash, length)) {
                double.push(file.path.clone());
                continue;
            }
            let last = file.path.rsplit('/').next().unwrap_or(&file.path);
            let name = String::from(entry.map_or(last, |entry| entry.name.as_str()));
            // A file from the future or without a time is as old as its import.
            let time = entry.map_or(file.modified, |entry| entry.modified);
            let time = match time {
                time if time > 0 && time < call.now => time,
                _ => call.now,
            };
            let source = alloc::format!("{FOLDER}/{}", file.path);
            let content = if content.len() <= INLINE && inline + content.len() <= ALL_INLINE {
                inline += content.len();
                Content::Inline(content)
            } else {
                match self.make(call, &store, &kind, &name, &content).await {
                    Ok(id) => Content::Made(id),
                    Err(error) => {
                        info!("an object cannot be made: {error}");
                        let why = match error {
                            CallError::Service(StoreError::NoSpace) => Left::Space,
                            _ => Left::Unreadable,
                        };
                        left.entry(why).or_default().push(file.path.clone());
                        continue;
                    }
                }
            };
            size += length;
            if let Some(entry) = entry {
                ends.insert(entry.id, End::New(new.len()));
            }
            new.push(New {
                name,
                kind,
                time,
                source,
                content,
                properties: entry.map(properties).unwrap_or_default(),
            });
        }
        let files = new.len();
        let taken: BTreeSet<ObjectId> = ends.keys().copied().collect();
        let chosen: BTreeSet<&str> = wanted.files.iter().map(|f| f.path.as_str()).collect();
        let wants_side = |side: &str| !wanted.chosen || chosen.contains(side);
        for entry in sides.0.wanted(&taken, wants_side) {
            if let Some(id) = known.container(&store, entry).await {
                ends.insert(entry.id, End::There(id));
                continue;
            }
            ends.insert(entry.id, End::New(new.len()));
            new.push(New {
                name: entry.name.clone(),
                kind: entry.kind.clone(),
                time: if entry.created > 0 && entry.created < call.now {
                    entry.created
                } else {
                    call.now
                },
                source: String::new(),
                content: Content::Inline(Vec::new()),
                properties: properties(entry),
            });
        }
        let relations = self.relations(&store, &sides.0, &ends, &new).await;

        let count = new.len();
        let summary = self.summary(call, &new[..files], count - files, size, &double, &left);
        info!(
            "import: {files} new, {} known, {} left out",
            double.len(),
            left.values().map(Vec::len).sum::<usize>()
        );
        if new.is_empty() && relations.is_empty() {
            if double.is_empty() && !left.is_empty() {
                return Err(Failure::failed(summary));
            }
            let found = there.into_iter().map(Value::Object).collect();
            return Ok(Done {
                value: Value::List(found),
                ..Done::new(summary)
            });
        }
        let made: Vec<ObjectId> = new
            .iter()
            .filter_map(|new| match new.content {
                Content::Made(id) => Some(id),
                Content::Inline(_) => None,
            })
            .collect();
        match self.commit(call, &store, &summary, new, relations).await {
            Ok((mut ids, undo)) => {
                ids.extend(there);
                Ok(Done {
                    value: Value::List(ids.into_iter().map(Value::Object).collect()),
                    summary,
                    undo: (undo != 0).then_some(Undo::Store(undo)),
                })
            }
            Err(error) => {
                // Nothing half is left behind.
                for id in made {
                    let _ = store.erase(id).await;
                }
                Err(call.failure(error))
            }
        }
    }

    /// The content of one file.
    async fn take(
        &self,
        call: &Call,
        folder: &exchange::Client,
        file: &SharedFile,
    ) -> Result<Vec<u8>, Left> {
        if let Some(why) = left_of(file.problem) {
            return Err(why);
        }
        if file.size > LARGEST {
            return Err(Left::TooLarge);
        }
        let memory = Memory::create((file.size as usize).max(1)).map_err(|_| Left::Unreadable)?;
        let shared = memory
            .duplicate(Rights::SAME)
            .map_err(|_| Left::Unreadable)?;
        let size = match folder.read_into(&file.path, shared).await {
            Ok(size) => size,
            Err(CallError::Service(ExchangeError::Gone)) => return Err(Left::Gone),
            Err(CallError::Service(ExchangeError::TooLarge)) => return Err(Left::TooLarge),
            Err(error) => {
                info!("a file of {} cannot be read: {error}", call.author);
                return Err(Left::Unreadable);
            }
        };
        copy(&memory, size).ok_or(Left::Unreadable)
    }

    /// An object with content that does not fit into the transaction, in
    /// Recovery until that brings it out.
    async fn make(
        &self,
        call: &Call,
        store: &object_store::Client,
        kind: &str,
        name: &str,
        content: &[u8],
    ) -> Result<ObjectId, CallError<StoreError>> {
        let device = || CallError::Service(StoreError::Device);
        let info = store
            .create(kind, name, &[], &[], call.origin, &call.author)
            .await?;
        let written = async {
            store.set_recovery(info.id, true).await?;
            let access = Access {
                read: true,
                write: true,
                delegate: false,
            };
            let object = store.open(info.id, access, &call.author).await?;
            let object = object.into_client();
            let head = info.head;
            let data = filled(content).ok_or_else(device)?;
            object
                .commit_memory(head, data, content.len() as u64, "")
                .await?;
            Ok(info.id)
        };
        let result = written.await;
        if result.is_err() {
            let _ = store.set_recovery(info.id, true).await;
            let _ = store.erase(info.id).await;
        }
        result
    }

    /// The side files that can be read, and their paths.
    async fn sides(
        &self,
        call: &Call,
        folder: &exchange::Client,
        files: &[SharedFile],
    ) -> (Sides, BTreeSet<String>) {
        let (mut sides, mut read) = (Vec::new(), BTreeSet::new());
        for file in files.iter().filter(|file| file.size <= side::LARGEST) {
            let Ok(content) = self.take(call, folder, file).await else {
                continue;
            };
            // What cannot be read as one is a file like others.
            let text = core::str::from_utf8(&content).ok();
            if let Some(side) = text.and_then(side::read) {
                sides.push((file.path.clone(), side));
                read.insert(file.path.clone());
            }
        }
        (Sides::new(sides), read)
    }

    /// The relations of the side files of which one end is new. Nothing
    /// changes between two objects that were here.
    async fn relations(
        &self,
        store: &object_store::Client,
        sides: &Sides,
        ends: &BTreeMap<ObjectId, End>,
        new: &[New],
    ) -> Vec<(End, End, String, u32)> {
        let mut found = Vec::new();
        // Containment among the new ones, to keep it free of circles.
        let mut inside: Vec<(ObjectId, ObjectId)> = Vec::new();
        let mut seen = BTreeSet::new();
        for link in &sides.links {
            if !seen.insert((link.from, link.to, link.kind.clone())) {
                continue;
            }
            let mut pair = Vec::new();
            for id in [link.from, link.to] {
                if let Some(end) = ends.get(&id) {
                    pair.push(*end);
                    continue;
                }
                match store.info(id).await {
                    Ok(info) if !info.recovery && side::is_user_kind(&info.kind) => {
                        pair.push(End::There(id));
                    }
                    _ => break,
                }
            }
            let [from, to] = pair[..] else { continue };
            if !matches!(from, End::New(_)) && !matches!(to, End::New(_)) {
                continue;
            }
            if link.kind == CONTAINS {
                let container = match from {
                    End::New(index) => new.get(index).is_some_and(|n| is_container(&n.kind)),
                    End::There(id) => store
                        .info(id)
                        .await
                        .is_ok_and(|info| is_container(&info.kind)),
                };
                if !container || closes_circle(&inside, link.from, link.to) {
                    continue;
                }
                inside.push((link.from, link.to));
            }
            found.push((from, to, link.kind.clone(), link.confidence));
        }
        found
    }

    async fn commit(
        &self,
        call: &Call,
        store: &object_store::Client,
        summary: &str,
        new: Vec<New>,
        relations: Vec<(End, End, String, u32)>,
    ) -> Result<(Vec<ObjectId>, u64), CallError<StoreError>> {
        let texts = call.texts();
        let collection = call.arguments.object("collection");
        let transaction = store.begin(call.origin, &call.author, summary).await?;
        let transaction = transaction.into_client();
        // What lies in a collection that comes with it stays there.
        let held: BTreeSet<usize> = relations
            .iter()
            .filter_map(|(from, to, kind, _)| match (from, to) {
                (End::New(_), End::New(to)) if kind == CONTAINS => Some(*to),
                _ => None,
            })
            .collect();
        let mut ids = Vec::new();
        for (index, new) in new.into_iter().enumerate() {
            let mut properties = new.properties;
            if !new.source.is_empty() {
                properties.push(Property {
                    name: texts.exchange_property().into(),
                    value: Value::Text(new.source),
                });
            }
            let id = match new.content {
                Content::Inline(content) => {
                    transaction
                        .create(&new.kind, &new.name, &content, &properties)
                        .await?
                }
                Content::Made(id) => {
                    transaction.set_recovery(id, false).await?;
                    for property in &properties {
                        transaction.set_property(id, property).await?;
                    }
                    id
                }
            };
            transaction.set_time(id, new.time).await?;
            let into = collection.filter(|_| !held.contains(&index));
            place(call, &transaction, id, into).await?;
            ids.push(id);
        }
        for (from, to, kind, confidence) in relations {
            let id = |end| match end {
                End::New(index) => ids.get(index).copied(),
                End::There(id) => Some(id),
            };
            if let (Some(source), Some(target)) = (id(from), id(to)) {
                let relation = Relation {
                    source,
                    target,
                    kind,
                    origin: call.origin,
                    confidence,
                    time: 0,
                };
                transaction.relate(&relation).await?;
            }
        }
        let done = transaction.commit().await?;
        Ok((ids, done.undo))
    }

    /// A sentence for what came, one for what was here and one for each reason
    /// something was left out.
    fn summary(
        &self,
        call: &Call,
        new: &[New],
        collections: usize,
        size: u64,
        double: &[String],
        left: &BTreeMap<Left, Vec<String>>,
    ) -> String {
        let texts = call.texts();
        let size = call.locale.size(size);
        let mut sentences = Vec::new();
        match new {
            [] => {}
            [one] => sentences.push(texts.exchange_one(call.quote(&one.name), FOLDER, size)),
            all => sentences.push(texts.exchange_done(all.len() as i64, FOLDER, size)),
        }
        if collections > 0 {
            sentences.push(texts.exchange_collections(collections as i64));
        }
        let name = |path: &String| call.quote(path);
        match double {
            [] => {}
            [one] => sentences.push(texts.exchange_known(name(one))),
            all => sentences.push(texts.exchange_known_many(all.len() as i64)),
        }
        for (why, paths) in left {
            sentences.push(match paths.as_slice() {
                [one] => match why {
                    Left::Gone if one.is_empty() => texts.exchange_gone_one().into(),
                    Left::Gone => texts.exchange_gone(name(one)),
                    Left::Unreadable => texts.exchange_unreadable(name(one)),
                    Left::TooLarge => texts.exchange_large(name(one), call.locale.memory(LARGEST)),
                    Left::Name => texts.exchange_name(name(one)),
                    Left::Link => texts.exchange_link(name(one)),
                    Left::Special => texts.exchange_special(name(one)),
                    Left::Space => texts.exchange_space(name(one)),
                },
                all => {
                    let count = all.len() as i64;
                    match why {
                        Left::Gone => texts.exchange_gone_many(count),
                        Left::Unreadable => texts.exchange_unreadable_many(count),
                        Left::TooLarge => {
                            texts.exchange_large_many(count, call.locale.memory(LARGEST))
                        }
                        Left::Name => texts.exchange_name_many(count),
                        Left::Link => texts.exchange_link_many(count),
                        Left::Special => texts.exchange_special_many(count),
                        Left::Space => texts.exchange_space_many(count),
                    }
                }
            });
        }
        match sentences.is_empty() {
            true => texts.exchange_nothing(FOLDER),
            false => sentences.join(" "),
        }
    }
}

/// Whether a file may be a side file of an export.
pub fn is_side(path: &str) -> bool {
    path.ends_with(side::ENDING)
}

/// Tags and properties of a side file as those of an object.
fn properties(entry: &Entry) -> Vec<Property> {
    let mut all: Vec<Property> = entry
        .properties
        .iter()
        .filter(|(name, _)| name != "tags")
        .map(|(name, value)| Property {
            name: name.clone(),
            value: Value::Text(value.clone()),
        })
        .collect();
    if !entry.tags.is_empty() {
        let tags = entry.tags.iter().cloned().map(Value::Text).collect();
        all.push(Property {
            name: "tags".into(),
            value: Value::List(tags),
        });
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_decides_the_kind() {
        let png = [PNG, b"rest"].concat();
        assert_eq!(read_as("a.txt", png.clone()), ("image/png", png));
        assert_eq!(
            read_as("a.png", b"no".to_vec()).0,
            "application/octet-stream"
        );
        let windows = "\u{feff}eins\r\nzwei\rdrei\r\n".as_bytes().to_vec();
        assert_eq!(
            read_as("A.TXT", windows.clone()),
            (NOTE, b"eins\nzwei\rdrei\n".to_vec())
        );
        assert_eq!(read_as("x/readme.md", b"# a".to_vec()).0, NOTE);
        // Not text after all: the bytes stay.
        for content in [b"a\0b".to_vec(), b"\xff\xfe".to_vec()] {
            assert_eq!(
                read_as("a.txt", content.clone()),
                ("application/octet-stream", content)
            );
        }
        assert_eq!(read_as("a.csv", windows.clone()).1, windows);
        assert_eq!(read_as("f.jpeg", Vec::new()).0, "image/jpeg");
        assert_eq!(read_as("a.WAV", Vec::new()).0, "audio/wav");
        assert_eq!(read_as("a.flac", Vec::new()).0, "audio/flac");
        assert_eq!(read_as("a.mp3", Vec::new()).0, "audio/mpeg");
        let jpeg = [JPEG, b"rest"].concat();
        assert_eq!(read_as("IMG_1", jpeg.clone()), ("image/jpeg", jpeg));
    }

    #[test]
    fn groups_by_name() {
        assert_eq!(group("a/Foto.JPG"), Group::Pictures);
        assert_eq!(group("notes.md"), Group::Texts);
        assert_eq!(group("png"), Group::Others);
        assert_eq!(group("a.png/b"), Group::Others);
    }
}
