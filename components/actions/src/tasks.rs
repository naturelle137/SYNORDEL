//! The tasks in notes: listing them, ticking one and opening its note there.
//! The lines of the notes are all there is; the index is derived from them.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::tasks::{self, Fit, Index, NOTE, Task, Wanted};
use synordel_action_kit::{Failure, quote};
use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin, Property, Value};
use synordel_contracts::content::{fetch, query_all};
use synordel_contracts::draft::{DRAFT, Draft};
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectInfo, Query, StoreError, data_object};
use synordel_i18n::Locale;
use synordel_rt::{Memory, info};

use crate::Texts;
use crate::call::{Call, Done, store_failure};
use crate::objects::Objects;
use crate::undo::{Obstacle, Undo};

/// Tasks of one answer, and the bytes of their words: it is one message.
const MOST_LISTED: usize = 200;
const MOST_BYTES: usize = 24 << 10;
/// Largest note that is changed, as much as the editor takes.
const MAX_TEXT: u64 = 4 << 20;
/// Content that fits into a message.
const MAX_MESSAGE: usize = 48 << 10;
/// Attempts while somebody else writes.
const ATTEMPTS: usize = 3;

pub struct Tasks {
    objects: Objects,
    index: Index,
}

/// Who changes a note, and in whose language.
struct By<'a> {
    origin: Origin,
    author: &'a str,
    locale: Locale,
}

/// Why a sign was not set.
enum Stale {
    /// The line is not what it was.
    Changed,
    /// It is as wanted already.
    Already,
    Failure(Failure),
}

/// What was ticked.
struct Ticked {
    line: u32,
    task: String,
    name: String,
}

fn row(note: ObjectId, task: &Task) -> Value {
    Value::List(Vec::from([
        Value::Object(note),
        Value::Int(task.line.into()),
        Value::Text(task.text.clone()),
    ]))
}

impl Tasks {
    pub fn new(objects: Objects) -> Tasks {
        Tasks {
            objects,
            index: Index::default(),
        }
    }

    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        match call.action.as_str() {
            "task.find" => self.find(call).await,
            "task.tick" => self.tick(call).await,
            "task.open" => self.open(call).await,
            action => {
                let texts = synordel_action_kit::Texts::new(call.locale);
                Err(Failure::failed(texts.problem_unknown(action)))
            }
        }
    }

    async fn store(&self, locale: Locale) -> Result<object_store::Client, Failure> {
        let store = self.objects.storage.client().await;
        store.map_err(|_| Failure::failed(Texts::new(locale).problem_storage()))
    }

    /// The notes a call is about, up to date in the index, by their names.
    async fn notes(&self, call: &Call) -> Result<Vec<ObjectInfo>, Failure> {
        let store = self.store(call.locale).await?;
        let mut notes = match call.arguments.object("note") {
            Some(id) => {
                let info = call.info(id)?;
                if info.recovery {
                    let reason = call.texts().task_recovery(call.name(id));
                    return Err(Failure::failed(reason));
                }
                Vec::from([info.clone()])
            }
            None => {
                let query = Query {
                    kinds: Vec::from([NOTE.into()]),
                    collection: call.scopes.first().copied(),
                    ..Query::default()
                };
                let notes = query_all(&store, &query, usize::MAX).await;
                let notes = notes.map_err(|error| call.failure(error))?;
                // Only what was asked for in full tells what is gone.
                if call.scopes.is_empty() {
                    self.index.keep(notes.iter());
                }
                notes
            }
        };
        for scope in call.scopes.iter().skip(1) {
            let query = Query {
                collection: Some(*scope),
                ..Query::default()
            };
            let inside = query_all(&store, &query, usize::MAX).await;
            let inside = inside.map_err(|error| call.failure(error))?;
            notes.retain(|note| inside.iter().any(|other| other.id == note.id));
        }
        notes.sort_by_cached_key(|note| (note.name.to_lowercase(), note.id));
        self.index.update(&store, notes.iter(), &call.author).await;
        Ok(notes)
    }

    async fn find(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let notes = self.notes(call).await?;
        let wanted = call.arguments.text("text").and_then(Wanted::new);
        let (mut rows, mut all, mut bytes) = (Vec::new(), 0, 0);
        for note in &notes {
            let tasks = self.index.tasks(note.id);
            for task in tasks.iter().flat_map(|tasks| tasks.iter()) {
                let fits = |wanted: &Wanted| wanted.fit(&task.text).is_some();
                if task.done || !wanted.as_ref().is_none_or(fits) {
                    continue;
                }
                all += 1;
                if rows.len() < MOST_LISTED && bytes + task.text.len() <= MOST_BYTES {
                    bytes += task.text.len();
                    rows.push(row(note.id, task));
                }
            }
        }
        let summary = match (all, call.arguments.object("note")) {
            (0, Some(note)) => texts.task_none_in(call.name(note)),
            (0, None) => texts.task_none().into(),
            _ if rows.len() < all => texts.task_found_part(all as i64, rows.len() as i64),
            _ => texts.task_found(all as i64),
        };
        Ok(Done {
            value: match rows.is_empty() {
                true => Value::None,
                false => Value::List(rows),
            },
            summary,
            undo: None,
        })
    }

    async fn tick(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let given = call.arguments.text("text").unwrap_or("").trim();
        let done = !matches!(call.arguments.get("done"), Some(Value::Bool(false)));
        let by = By {
            origin: call.origin,
            author: &call.author,
            locale: call.locale,
        };
        let line = call.arguments.int("line");
        if let (Some(note), Some(line)) = (call.arguments.object("note"), line) {
            let line = u32::try_from(line).ok();
            let line = line.ok_or_else(|| Failure::arguments(texts.task_changed()))?;
            let words = tasks::shown(given);
            let same = |task: &str| task == words;
            return match self.set(&by, (note, line), &same, done).await {
                Ok(ticked) => Ok(self.report(call, note, ticked, done)),
                Err(Stale::Changed) => Err(Failure::failed(texts.task_changed())),
                Err(Stale::Already) => {
                    let task = call.quote(&words);
                    Ok(Done::new(match done {
                        true => texts.task_already(task),
                        false => texts.task_already_open(task),
                    }))
                }
                Err(Stale::Failure(failure)) => Err(failure),
            };
        }
        // Somebody has named it: it has to be clear which one is meant.
        let wanted = Wanted::new(given);
        let wanted = wanted.ok_or_else(|| Failure::arguments(texts.append_empty()))?;
        let notes = self.notes(call).await?;
        let mut best: Vec<(Fit, &ObjectInfo, Task)> = Vec::new();
        let mut there_already = false;
        for note in &notes {
            let tasks = self.index.tasks(note.id);
            for task in tasks.iter().flat_map(|tasks| tasks.iter()) {
                let Some(fit) = wanted.fit(&task.text) else {
                    continue;
                };
                if task.done == done {
                    there_already |= fit == Fit::Exact || fit == Fit::Words;
                    continue;
                }
                let level = best.first().map_or(Fit::Part, |first| first.0);
                if best.is_empty() || fit > level {
                    best.clear();
                    best.push((fit, note, task.clone()));
                } else if fit == level && best.len() < MOST_LISTED {
                    best.push((fit, note, task.clone()));
                }
            }
        }
        let quoted = call.quote(&tasks::shown(given));
        match best.as_slice() {
            [] => Err(Failure::failed(match call.arguments.object("note") {
                _ if there_already && done => texts.task_already(quoted),
                _ if there_already => texts.task_already_open(quoted),
                Some(note) => texts.task_missing_in(quoted, call.name(note)),
                None => texts.task_missing(quoted),
            })),
            [(fit, note, task)] if *fit >= Fit::Words => {
                let same = |words: &str| words == task.text;
                match self.set(&by, (note.id, task.line), &same, done).await {
                    Ok(ticked) => Ok(self.report(call, note.id, ticked, done)),
                    Err(Stale::Failure(failure)) => Err(failure),
                    Err(_) => Err(Failure::failed(texts.task_changed())),
                }
            }
            several => {
                let mut bytes = 0;
                let rows = several.iter().take_while(|(_, _, task)| {
                    bytes += task.text.len();
                    bytes <= MOST_BYTES
                });
                Ok(Done {
                    value: Value::List(rows.map(|(_, note, task)| row(note.id, task)).collect()),
                    summary: texts.task_which().into(),
                    undo: None,
                })
            }
        }
    }

    fn report(&self, call: &Call, note: ObjectId, ticked: Ticked, done: bool) -> Done {
        let texts = call.texts();
        let (task, name) = (call.quote(&ticked.task), call.quote(&ticked.name));
        Done {
            summary: match done {
                true => texts.task_ticked(task, name),
                false => texts.task_unticked(task, name),
            },
            undo: Some(Undo::Task {
                note,
                line: ticked.line,
                words: *blake3::hash(ticked.task.as_bytes()).as_bytes(),
                done,
            }),
            ..Done::default()
        }
    }

    /// Takes a tick back by the opposite one, so that what was written since
    /// stays.
    pub async fn revert(
        &self,
        (note, line, words): (ObjectId, u32, &[u8; 32]),
        done: bool,
        origin: Origin,
        author: &str,
        locale: Locale,
    ) -> Result<(), Obstacle> {
        let by = By {
            origin,
            author,
            locale,
        };
        let texts = Texts::new(locale);
        let same = |task: &str| blake3::hash(task.as_bytes()).as_bytes() == words;
        match self.set(&by, (note, line), &same, done).await {
            Ok(_) | Err(Stale::Already) => Ok(()),
            Err(Stale::Changed) => Err(Obstacle::lasting(Failure::failed(texts.undo_changed()))),
            Err(Stale::Failure(failure)) => Err(Obstacle::passing(failure)),
        }
    }

    /// Sets the sign of one task, as a new version of the note. What the editor
    /// of the note has typed and not made a version yet goes with it.
    async fn set(
        &self,
        by: &By<'_>,
        (note, line): (ObjectId, u32),
        wanted: &dyn Fn(&str) -> bool,
        done: bool,
    ) -> Result<Ticked, Stale> {
        let texts = Texts::new(by.locale);
        let failure = |error| Stale::Failure(store_failure(error, &texts));
        let device = || Stale::Failure(Failure::failed(texts.problem_storage()));
        let store = self.store(by.locale).await.map_err(Stale::Failure)?;
        let access = Access {
            read: true,
            write: true,
            delegate: false,
        };
        let data = store.open(note, access, by.author).await;
        let data: data_object::Client = data.map_err(failure)?.into_client();
        let mut attempt = 1;
        loop {
            let info = data.info().await.map_err(failure)?;
            let name = info.name.clone();
            let refuse = |reason| Stale::Failure(Failure::failed(reason));
            if info.recovery {
                return Err(refuse(texts.task_recovery(quote(&name, by.locale))));
            }
            let too_long = || refuse(texts.task_long(quote(&name, by.locale)));
            let content = fetch(&data, Some(info.head), MAX_TEXT).await;
            let (content, size) = content.map_err(failure)?;
            let content = content.ok_or_else(too_long)?;
            let mut bytes = alloc::vec![0; size as usize];
            content.read(0, &mut bytes).map_err(|_| device())?;
            let text = String::from_utf8(bytes).map_err(|_| Stale::Changed)?;
            let typed = tasks::typed(&text, &info);
            let drafted = Draft::of(&info).is_some_and(|draft| draft.base == info.head);
            let current = typed.unwrap_or(text);
            let Some(found) = tasks::find(&current, Some(line), wanted, done) else {
                let there = tasks::of_text(&current)
                    .any(|task| task.line == line && task.done == done && wanted(&task.text));
                return Err(match there {
                    true => Stale::Already,
                    false => Stale::Changed,
                });
            };
            let task = tasks::of_text(&current).find(|task| task.line == found);
            let task = task.ok_or(Stale::Changed)?.text;
            let new = tasks::set(&current, found, done).ok_or(Stale::Changed)?;
            let message = match done {
                true => texts.task_version_ticked(quote(&task, by.locale)),
                false => texts.task_version_unticked(quote(&task, by.locale)),
            };
            let written = self
                .write(&store, by, &data, (&info, drafted), &new, &message)
                .await;
            match written {
                Ok(()) => {
                    // The words are the user's; the log has the line only.
                    let what = if done { "ticked" } else { "opened again" };
                    info!("{what} line {found}");
                    return Ok(Ticked {
                        line: found,
                        task,
                        name,
                    });
                }
                Err(CallError::Service(StoreError::Conflict)) if attempt < ATTEMPTS => attempt += 1,
                Err(error) => return Err(failure(error)),
            }
        }
    }

    /// Makes `text` the next version. A draft that is part of it goes.
    async fn write(
        &self,
        store: &object_store::Client,
        by: &By<'_>,
        data: &data_object::Client,
        (info, drafted): (&ObjectInfo, bool),
        text: &str,
        message: &str,
    ) -> Result<(), CallError<StoreError>> {
        let none = Property {
            name: DRAFT.into(),
            value: Value::None,
        };
        if text.len() <= MAX_MESSAGE {
            let transaction = store.begin(by.origin, by.author, message).await?;
            let transaction = transaction.into_client();
            transaction
                .commit_object(info.id, info.head, text.as_bytes())
                .await?;
            if drafted {
                transaction.set_property(info.id, &none).await?;
            }
            transaction.commit().await?;
        } else {
            let memory = Memory::create_committed(text.len())
                .and_then(|memory| memory.write(0, text.as_bytes()).map(|()| memory));
            let memory = memory.map_err(|_| CallError::Service(StoreError::NoSpace))?;
            let size = text.len() as u64;
            data.commit_memory(info.head, memory, size, message).await?;
            if drafted {
                data.set_property(&none).await?;
            }
        }
        Ok(())
    }

    async fn open(&self, call: &Call) -> Result<Done, Failure> {
        let note = call.object("note")?;
        let line = call.arguments.int("line").unwrap_or(1);
        let line = Property {
            name: "line".into(),
            value: Value::Int(line),
        };
        let done = self.objects.launch_for(call, note, &[line]).await?;
        Ok(Done {
            value: Value::None,
            ..done
        })
    }
}
