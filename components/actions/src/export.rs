//! `exchange.export`: objects become ordinary files in the folder of the host.
//!
//! A note is Markdown, everything else keeps its bytes; a collection is a
//! folder. What a file cannot say is written to a side file (`side`). A side
//! file that describes files this export does not write stays, and the new one
//! gets a number. Files
//! are staged and get their names together, so a full or read-only folder
//! changes nothing there. A file with other content at one of the names is
//! replaced only if the user has agreed: the action is then irreversible, and
//! the argument `replace` holds a mark of the files that were named in the
//! question.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::{Failure, join};
use synordel_contracts::common::{ObjectId, Value};
use synordel_contracts::content::fetch;
use synordel_contracts::exchange::exchange_writer::{self, Found};
use synordel_contracts::exchange::{Exchange, ExchangeError, ExchangeWriter};
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectInfo, ObjectStore, Relation, StoreError};
use synordel_contracts::{CallError, LARGEST_IMPORT};
use synordel_rt::sync::Mutex;
use synordel_rt::{Memory, Rights, Service, info};

use crate::call::{Call, Done};
use crate::catalogue::{COLLECTION, CONTEXT, NOTE};
use crate::import::FOLDER;
use crate::side::{self, Entry, Link, Side};

/// Largest object that is written; a copy passes through the memory of this
/// component.
const LARGEST: u64 = 128 << 20;
/// Files of one export.
const MOST: usize = 4096;
/// Folders in folders; the files in the last one can still be imported.
const DEPTH: usize = 3;
/// Bytes of a name without its ending. Hosts take 255.
const NAME: usize = 180;
/// Files that a question names.
const NAMED: usize = 8;
const CONTAINS: &str = "contains";

// ---- names ------------------------------------------------------------------

/// Names Windows keeps for devices, with any ending.
fn is_reserved(stem: &str) -> bool {
    let stem = stem.trim_end().to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    let rest = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    let mut rest = rest.unwrap_or("").chars();
    matches!(
        (rest.next(), rest.next()),
        (Some('0'..='9' | '¹' | '²' | '³'), None)
    )
}

/// The name of an object as a file name of Linux and Windows.
fn plain(name: &str) -> String {
    let readable = name.chars().map(|c| match c {
        '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
        '\n' | '\t' => ' ',
        c => c,
    });
    let unseen = |c: &char| {
        !c.is_control()
            && !matches!(
                c,
                '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            )
            && !matches!(c, '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{fffd}')
    };
    let readable: String = readable.filter(unseen).collect();
    // Windows drops dots and spaces at the end; a dot in front hides.
    let trimmed = readable.trim_matches(|c| c == '.' || c == ' ');
    String::from(trimmed)
}

/// `name` in at most `limit` bytes, cut between characters.
fn cut(name: &str, limit: usize) -> &str {
    let mut end = name.len().min(limit);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].trim_end_matches([' ', '.'])
}

/// The ending a file of this kind has to have, and others that do as well.
fn endings(kind: &str) -> &'static [&'static str] {
    match kind {
        NOTE => &["md", "markdown", "txt", "text"],
        "image/png" => &["png"],
        "image/jpeg" => &["jpg", "jpeg"],
        "image/gif" => &["gif"],
        "image/webp" => &["webp"],
        "application/pdf" => &["pdf"],
        _ => &[],
    }
}

/// Stem and ending (with its dot) of the file of an object.
fn file_name(name: &str, kind: &str, folder: bool) -> (String, String) {
    let mut name = plain(name);
    if name.is_empty() {
        name = "Objekt".into();
    }
    // That is what side files are called.
    if name.to_lowercase().ends_with(side::ENDING) {
        name = name.replace('.', "-");
    }
    let split = name.rsplit_once('.').filter(|(stem, ending)| {
        !folder && !stem.is_empty() && ending.len() <= 16 && !ending.contains(' ')
    });
    let (mut stem, mut ending) = match split {
        Some((stem, ending)) => (String::from(stem), alloc::format!(".{ending}")),
        None => (name.clone(), String::new()),
    };
    let wanted = if folder { &[][..] } else { endings(kind) };
    if let Some(first) = wanted.first() {
        let fits = |own: &&str| ending.len() > 1 && ending[1..].eq_ignore_ascii_case(own);
        if !wanted.iter().any(fits) {
            stem = name;
            ending = alloc::format!(".{first}");
        }
    }
    let room = NAME.saturating_sub(ending.len());
    stem = cut(&stem, room).into();
    if is_reserved(stem.split('.').next().unwrap_or("")) {
        let at = stem.find('.').unwrap_or(stem.len());
        stem.insert(at, '_');
    }
    (stem, ending)
}

/// The names that are taken in one folder, without regard to case.
#[derive(Default)]
struct Names(BTreeSet<String>);

impl Names {
    /// Equal names get a number.
    fn take(&mut self, (stem, ending): (String, String)) -> String {
        let mut name = alloc::format!("{stem}{ending}");
        let mut number = 1;
        while !self.0.insert(name.to_lowercase()) {
            number += 1;
            name = alloc::format!("{stem} ({number}){ending}");
        }
        name
    }
}

// ---- what is written ----------------------------------------------------------

enum Source {
    Object(ObjectId),
    Text(String),
}

struct File {
    /// From the shared folder on.
    path: String,
    source: Source,
    size: u64,
    /// Other content is at this name.
    replace: bool,
    /// The file is there already with this content.
    same: bool,
}

pub struct Plan {
    /// The files of the objects, then the side file.
    files: Vec<File>,
    /// The collection, if it is the only thing that goes out.
    collection: Option<String>,
    /// The folder of that collection.
    folder: String,
    /// The objects that were named.
    named: Vec<String>,
}

impl Plan {
    fn replaced(&self) -> Vec<&str> {
        let replaced = self.files.iter().filter(|file| file.replace);
        replaced.map(|file| file.path.as_str()).collect()
    }

    /// Stands for the files a question names.
    pub fn mark(&self) -> Option<Vec<u8>> {
        let replaced = self.replaced();
        (!replaced.is_empty()).then(|| {
            let all = replaced.join("\0");
            Vec::from(*blake3::hash(all.as_bytes()).as_bytes())
        })
    }

    fn target(&self) -> String {
        match self.folder.as_str() {
            "" => FOLDER.into(),
            folder => alloc::format!("{FOLDER}/{folder}"),
        }
    }
}

/// What the walk through the objects has found.
struct Walk<'a> {
    call: &'a Call,
    store: &'a object_store::Client,
    files: Vec<File>,
    /// Path from the shared folder on.
    entries: Vec<Entry>,
    relations: Vec<Relation>,
    names: BTreeMap<ObjectId, String>,
    folders: BTreeMap<String, Names>,
    /// Collections on the way down.
    above: BTreeSet<ObjectId>,
}

fn joined(folder: &str, name: &str) -> String {
    match folder {
        "" => name.into(),
        folder => alloc::format!("{folder}/{name}"),
    }
}

fn is_container(kind: &str) -> bool {
    kind == COLLECTION || kind == CONTEXT
}

fn entry(info: &ObjectInfo, file: String) -> Entry {
    let mut tags = Vec::new();
    let mut properties = Vec::new();
    for property in &info.properties {
        match &property.value {
            Value::List(all) if property.name == "tags" => {
                tags = all
                    .iter()
                    .filter_map(|tag| match tag {
                        Value::Text(tag) => Some(tag.clone()),
                        _ => None,
                    })
                    .collect();
            }
            Value::Text(value) if !is_own(&property.name) => {
                properties.push((property.name.clone(), value.clone()));
            }
            _ => {}
        }
    }
    Entry {
        id: info.id,
        file,
        name: info.name.clone(),
        kind: info.kind.clone(),
        size: info.size,
        created: info.created,
        // A collection is changed by what the user does not see as a change,
        // such as arranging it.
        modified: if is_container(&info.kind) {
            info.created
        } else {
            info.modified
        },
        tags,
        properties,
    }
}

/// Properties programs keep for themselves, and where an import came from.
fn is_own(name: &str) -> bool {
    const OWN: [&str; 10] = [
        "tags", "tiles", "views", "order", "active", "draft", "setup", "field", "Herkunft",
        "Source",
    ];
    OWN.contains(&name)
}

impl Walk<'_> {
    /// Whether an object is part of what the user sees and the caller may see.
    async fn visible(&self, info: &ObjectInfo) -> Result<bool, Failure> {
        let own = info.kind.starts_with("system/") || info.kind.starts_with("console/");
        if info.recovery || own && !is_container(&info.kind) {
            return Ok(false);
        }
        if self.call.scopes.is_empty() {
            return Ok(true);
        }
        let relations = self.relations_of(info.id).await?;
        Ok(self.call.scopes.iter().all(|&scope| {
            scope == info.id
                || relations
                    .iter()
                    .any(|r| r.kind == CONTAINS && r.source == scope && r.target == info.id)
        }))
    }

    async fn relations_of(&self, id: ObjectId) -> Result<Vec<Relation>, Failure> {
        let found = self.store.relations(id).await;
        found.map_err(|error| self.call.failure(error))
    }

    async fn info(&self, id: ObjectId) -> Result<Option<ObjectInfo>, Failure> {
        match self.store.info(id).await {
            Ok(info) => Ok(Some(info)),
            Err(CallError::Service(StoreError::NotFound)) => Ok(None),
            Err(error) => Err(self.call.failure(error)),
        }
    }

    /// Adds an object to `folder`, a collection with its members.
    async fn add(&mut self, info: ObjectInfo, folder: String, depth: usize) -> Result<(), Failure> {
        let too_many = || Failure::failed(self.call.texts().export_too_many(MOST as i64));
        if self.entries.len() >= MOST {
            return Err(too_many());
        }
        let relations = self.relations_of(info.id).await?;
        self.relations.extend(relations.iter().cloned());
        self.names.insert(info.id, info.name.clone());
        let is_folder = is_container(&info.kind);
        let taken = self.folders.entry(folder.clone()).or_default();
        if !is_folder {
            let path = joined(
                &folder,
                &taken.take(file_name(&info.name, &info.kind, false)),
            );
            self.entries.push(entry(&info, path.clone()));
            self.files.push(File {
                path,
                source: Source::Object(info.id),
                size: info.size,
                replace: false,
                same: false,
            });
            return Ok(());
        }
        // Deeper than a folder is looked into, members stay where they are.
        let inside = match depth < DEPTH {
            true => joined(
                &folder,
                &taken.take(file_name(&info.name, &info.kind, true)),
            ),
            false => folder,
        };
        self.entries.push(entry(&info, inside.clone()));
        if !self.above.insert(info.id) {
            return Ok(());
        }
        let mut members = Vec::new();
        for relation in &relations {
            if relation.kind != CONTAINS || relation.source != info.id {
                continue;
            }
            if let Some(member) = self.info(relation.target).await?
                && !self.above.contains(&member.id)
                && self.visible(&member).await?
            {
                members.push(member);
            }
        }
        // The same names on every export.
        members.sort_by(|a, b| (&a.name, a.created, a.id).cmp(&(&b.name, b.created, b.id)));
        for member in members {
            Box::pin(self.add(member, inside.clone(), depth + 1)).await?;
        }
        self.above.remove(&info.id);
        Ok(())
    }

    /// The side file: entries relative to its folder, and all relations of
    /// what goes out.
    async fn side(mut self, base: &str) -> Result<(Vec<File>, Side), Failure> {
        for entry in &mut self.entries {
            entry.file = match entry.file.strip_prefix(base) {
                Some("") => ".".into(),
                Some(rest) => rest.trim_start_matches('/').into(),
                None => entry.file.clone(),
            };
        }
        let mut seen = BTreeSet::new();
        let mut links = Vec::new();
        let relations = core::mem::take(&mut self.relations);
        for relation in relations {
            let ends = (relation.source, relation.target, relation.kind.clone());
            if !seen.insert(ends) {
                continue;
            }
            let mut names = Vec::new();
            for id in [relation.source, relation.target] {
                if let Some(name) = self.names.get(&id) {
                    names.push(name.clone());
                    continue;
                }
                // What a restricted caller does not export, it does not learn.
                let other = self.info(id).await?;
                match other {
                    Some(info) if self.call.scopes.is_empty() && self.visible(&info).await? => {
                        names.push(info.name);
                    }
                    _ => break,
                }
            }
            if let [from_name, to_name] = names.as_slice() {
                links.push(Link {
                    from: relation.source,
                    to: relation.target,
                    kind: relation.kind,
                    confidence: relation.confidence,
                    from_name: from_name.clone(),
                    to_name: to_name.clone(),
                });
            }
        }
        links.sort_by(|a, b| (a.from, a.to, &a.kind).cmp(&(b.from, b.to, &b.kind)));
        let side = Side {
            exported: self.call.now,
            entries: self.entries,
            links,
        };
        Ok((self.files, side))
    }
}

fn filled(content: &[u8]) -> Option<Memory> {
    let memory = Memory::create(content.len().max(1)).ok()?;
    memory.write(0, content).ok()?;
    Some(memory)
}

fn hash_of(memory: &Memory, size: u64) -> Option<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    let mut buffer = alloc::vec![0; 64 << 10];
    let mut offset = 0;
    while offset < size {
        let length = (size - offset).min(buffer.len() as u64) as usize;
        memory.read(offset as usize, &mut buffer[..length]).ok()?;
        hash.update(&buffer[..length]);
        offset += length as u64;
    }
    Some(hash.finalize())
}

pub struct Export {
    pub storage: Rc<Service<ObjectStore>>,
    pub exchange: Rc<Service<Exchange>>,
    pub writer: Service<ExchangeWriter>,
    /// What one export stages, another must not name.
    pub one: Mutex<()>,
}

impl Export {
    async fn writer(&self, call: &Call) -> Result<exchange_writer::Client, Failure> {
        let client = self.writer.client().await;
        client.map_err(|_| Failure::failed(call.texts().exchange_missing()))
    }

    /// One sentence for why the folder does not take the files.
    fn refused(&self, call: &Call, error: CallError<ExchangeError>) -> Failure {
        let texts = call.texts();
        Failure::failed(match error {
            CallError::Service(ExchangeError::NoFolder) => texts.exchange_missing().into(),
            CallError::Service(ExchangeError::NoSpace) => texts.export_full(FOLDER),
            CallError::Service(ExchangeError::ReadOnly) => texts.export_read_only(FOLDER),
            CallError::Service(ExchangeError::Exists) => texts.export_in_the_way(FOLDER),
            _ => texts.exchange_broken().into(),
        })
    }

    async fn content(
        &self,
        call: &Call,
        store: &object_store::Client,
        id: ObjectId,
    ) -> Result<Option<(Memory, u64)>, CallError<StoreError>> {
        let access = Access {
            read: true,
            write: false,
            delegate: false,
        };
        let object = store.open(id, access, &call.author).await?.into_client();
        let (memory, size) = fetch(&object, None, LARGEST).await?;
        Ok(memory.map(|memory| (memory, size)))
    }

    /// The content of the file at `path`, if it has this size.
    async fn read(&self, path: &str, size: u64) -> Option<Vec<u8>> {
        if size > LARGEST_IMPORT {
            return None;
        }
        let folder = self.exchange.client().await.ok()?;
        let memory = Memory::create((size as usize).max(1)).ok()?;
        let shared = memory.duplicate(Rights::SAME).ok()?;
        if folder.read_into(path, shared).await.ok()? != size {
            return None;
        }
        let mut content = alloc::vec![0; size as usize];
        memory.read(0, &mut content).ok()?;
        Some(content)
    }

    /// The name of the side file, from `plain` without its ending: the first
    /// that does not hold the description of a file outside `side`. Replacing
    /// that one would leave the file without its name, tags and relations.
    async fn side_path(
        &self,
        call: &Call,
        writer: &exchange_writer::Client,
        plain: &str,
        side: &Side,
    ) -> Result<String, Failure> {
        let written: BTreeSet<&str> = side.entries.iter().map(|e| e.file.as_str()).collect();
        let mut path = alloc::format!("{plain}{}", side::ENDING);
        // Ends at a free name at the latest.
        for number in 2_u64.. {
            let there = writer.look(&path).await;
            let there = there.map_err(|error| self.refused(call, error))?;
            if !matches!(there.found, Found::File) || there.size > side::LARGEST {
                break;
            }
            let old = self.read(&path, there.size).await;
            let old = old.and_then(|old| side::read(core::str::from_utf8(&old).ok()?));
            let others = |old: Side| {
                let mut entries = old.entries.iter();
                entries.any(|entry| !written.contains(entry.file.as_str()))
            };
            if !old.is_some_and(others) {
                break;
            }
            path = alloc::format!("{plain} ({number}){}", side::ENDING);
        }
        Ok(path)
    }

    /// What would be written, and what is there already.
    pub async fn plan(&self, call: &Call) -> Result<Plan, Failure> {
        let texts = call.texts();
        let writer = self.writer(call).await?;
        let storage = || Failure::failed(texts.problem_storage());
        let store = self.storage.client().await.map_err(|_| storage())?;
        let mut walk = Walk {
            call,
            store: &store,
            files: Vec::new(),
            entries: Vec::new(),
            relations: Vec::new(),
            names: BTreeMap::new(),
            folders: BTreeMap::new(),
            above: BTreeSet::new(),
        };
        let mut chosen = Vec::new();
        for id in call.arguments.objects("object") {
            let info = call.info(id)?;
            if walk.visible(info).await? {
                chosen.push(info.clone());
            }
        }
        if chosen.is_empty() {
            return Err(Failure::failed(texts.export_nothing()));
        }
        chosen.sort_by(|a, b| (&a.name, a.created, a.id).cmp(&(&b.name, b.created, b.id)));
        let named = chosen.iter().map(|info| info.name.clone()).collect();
        let only = match chosen.as_slice() {
            [one] if is_container(&one.kind) => Some(one.name.clone()),
            _ => None,
        };
        for info in chosen {
            walk.add(info, String::new(), 0).await?;
        }
        let first = walk.entries.first().map(|entry| entry.file.clone());
        let first = first.unwrap_or_default();
        // A collection carries its side file, anything else has it beside.
        let (base, side) = match &only {
            Some(_) => (first.clone(), alloc::format!("{first}/{first}")),
            None => (String::new(), first),
        };
        let (mut files, described) = walk.side(&base).await?;
        let text = side::write(&described);
        files.push(File {
            // Without its ending until the folder is looked at.
            path: side,
            size: text.len() as u64,
            source: Source::Text(text),
            replace: false,
            same: false,
        });
        let mut folders = BTreeSet::new();
        for file in &mut files {
            // A file where a folder has to be.
            for (at, _) in file.path.match_indices('/') {
                let folder = String::from(&file.path[..at]);
                if folders.insert(folder.clone()) {
                    let found = writer.look(&folder).await;
                    let found = found.map_err(|error| self.refused(call, error))?;
                    if !matches!(found.found, Found::Nothing | Found::Folder) {
                        let name = call.quote(&folder);
                        return Err(Failure::failed(texts.export_no_folder(name, FOLDER)));
                    }
                }
            }
            if matches!(file.source, Source::Text(_)) {
                file.path = self
                    .side_path(call, &writer, &file.path, &described)
                    .await?;
            }
            let there = writer.look(&file.path).await;
            let there = there.map_err(|error| self.refused(call, error))?;
            match there.found {
                Found::Nothing => {}
                Found::Folder => {
                    let name = call.quote(&file.path);
                    return Err(Failure::failed(texts.export_folder(name, FOLDER)));
                }
                Found::Other => file.replace = true,
                Found::File => {
                    let own = match &file.source {
                        // The side file: its own if only the time differs.
                        Source::Text(text) => {
                            file.same = there.size == file.size
                                && self
                                    .read(&file.path, there.size)
                                    .await
                                    .is_some_and(|old| side::same_but_time(&old, text.as_bytes()));
                            file.replace = !file.same;
                            continue;
                        }
                        Source::Object(id) if there.size == file.size => {
                            let content = self.content(call, &store, *id).await;
                            content
                                .ok()
                                .flatten()
                                .and_then(|(memory, size)| hash_of(&memory, size))
                        }
                        Source::Object(_) => None,
                    };
                    file.same = match own {
                        Some(hash) if there.size == file.size => self
                            .read(&file.path, there.size)
                            .await
                            .is_some_and(|old| blake3::hash(&old) == hash),
                        _ => false,
                    };
                    file.replace = !file.same;
                }
            }
        }
        Ok(Plan {
            files,
            collection: only,
            folder: base,
            named,
        })
    }

    /// The question or the sentence about what will happen.
    pub async fn preview(&self, call: &Call) -> Result<String, Failure> {
        let plan = self.plan(call).await?;
        let texts = call.texts();
        let replaced = plan.replaced();
        let names: Vec<String> = replaced.iter().map(|path| call.quote(path)).collect();
        Ok(match names.as_slice() {
            [] if plan.files.iter().all(|file| file.same) => texts.export_there(FOLDER),
            [] => {
                let names: Vec<String> = plan.named.iter().map(|n| call.quote(n)).collect();
                match names.len() {
                    0..=3 => texts.export_preview(join(&names, call.locale), FOLDER),
                    count => texts.export_preview_many(count as i64, FOLDER),
                }
            }
            [one] => texts.export_replace(one, FOLDER),
            all if all.len() <= NAMED => {
                texts.export_replace_many(all.len() as i64, FOLDER, join(all, call.locale))
            }
            all => {
                let first = all[..NAMED].join(", ");
                let more = (all.len() - NAMED) as i64;
                texts.export_replace_more(all.len() as i64, FOLDER, first, more)
            }
        })
    }

    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        let _one = self.one.lock().await;
        let plan = self.plan(call).await?;
        let texts = call.texts();
        // Only what the question has named is replaced.
        if plan.mark().as_deref() != call.arguments.bytes("replace") {
            return Err(Failure::failed(texts.export_changed(FOLDER)));
        }
        let writer = self.writer(call).await?;
        let storage = || Failure::failed(texts.problem_storage());
        let store = self.storage.client().await.map_err(|_| storage())?;
        // Left by an export that was not finished.
        let _ = writer.discard().await;
        info!("export: writing");
        let staged = self.stage(call, &store, &writer, &plan).await;
        let staged = match staged {
            Ok(staged) => writer
                .publish()
                .await
                .map(|()| staged)
                .map_err(|error| self.refused(call, error)),
            Err(failure) => Err(failure),
        };
        let (written, unread) = match staged {
            Ok(staged) => staged,
            Err(failure) => {
                let _ = writer.discard().await;
                info!("export: nothing written");
                return Err(failure);
            }
        };
        info!(
            "export: {} written, {} there, {} unreadable",
            written.len(),
            plan.files.iter().filter(|file| file.same).count(),
            unread.len()
        );
        Ok(Done::new(self.summary(call, &plan, &written, &unread)))
    }

    /// The files of objects that are written, and the objects that could not
    /// be read.
    async fn stage<'a>(
        &self,
        call: &Call,
        store: &object_store::Client,
        writer: &exchange_writer::Client,
        plan: &'a Plan,
    ) -> Result<(Vec<&'a File>, Vec<String>), Failure> {
        let texts = call.texts();
        let (mut written, mut unread) = (Vec::new(), Vec::new());
        // The side file is written even if only its time changes: it says what
        // was exported last.
        let due = |file: &&File| !file.same || matches!(file.source, Source::Text(_));
        for file in plan.files.iter().filter(due) {
            let content = match &file.source {
                Source::Text(text) => filled(text.as_bytes()).map(|m| (m, file.size)),
                Source::Object(id) => match self.content(call, store, *id).await {
                    Ok(content) => content,
                    Err(error) => {
                        info!("an object cannot be read: {error}");
                        unread.push(file.path.clone());
                        continue;
                    }
                },
            };
            let Some((memory, size)) = content else {
                unread.push(file.path.clone());
                continue;
            };
            let replace = file.replace || file.same;
            let staged = writer.stage(&file.path, memory, size, replace).await;
            staged.map_err(|error| self.refused(call, error))?;
            if !file.same {
                written.push(file);
            }
        }
        let objects = plan
            .files
            .iter()
            .filter(|f| matches!(f.source, Source::Object(_)));
        if !unread.is_empty() && unread.len() == objects.count() {
            return Err(Failure::failed(texts.problem_damaged()));
        }
        Ok((written, unread))
    }

    fn summary(&self, call: &Call, plan: &Plan, written: &[&File], unread: &[String]) -> String {
        let texts = call.texts();
        let target = plan.target();
        let objects: Vec<&&File> = written
            .iter()
            .filter(|file| matches!(file.source, Source::Object(_)))
            .collect();
        let bytes = objects.iter().map(|file| file.size).sum();
        let size = call.locale.size(bytes);
        let mut sentences = Vec::new();
        sentences.push(match (&plan.collection, objects.as_slice()) {
            _ if written.is_empty() => texts.export_there(FOLDER),
            (_, []) => texts.export_details(FOLDER),
            (Some(name), all) => {
                texts.export_collection(all.len() as i64, call.quote(name), target, size)
            }
            (None, [one]) => {
                let name = one.path.rsplit('/').next().unwrap_or(&one.path);
                texts.export_one(call.quote(name), target, size)
            }
            (None, all) => texts.export_done(all.len() as i64, target, size),
        });
        match unread {
            [] => {}
            [one] => sentences.push(texts.export_unread(call.quote(one))),
            all => sentences.push(texts.export_unread_many(all.len() as i64)),
        }
        sentences.join(" ")
    }
}
