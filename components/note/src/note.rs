//! What happens when: one change of the object at a time, everything else
//! waits in the model.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::common::Value;
use synordel_appkit::contracts::storage::{
    DataObject, ObjectInfo, StoreError, VersionId, data_object,
};
use synordel_appkit::ui::*;
use synordel_appkit::{Connections, Explain, Kit, Link, MAIN, WindowHandle, branch_name, glyph};
use synordel_i18n::Locale;
use synordel_idl::CallError;
use synordel_objects_ui::content::{self, Problem};
use synordel_objects_ui::difference;
use synordel_objects_ui::markup::{self, Kind};
use synordel_objects_ui::versions::Versions;
use synordel_rt::time::{sleep, timeout};
use synordel_rt::{debug, info};

use crate::edit;
use crate::keep::{
    self, JOURNAL_LIMIT, JOURNAL_PAUSE, Kept, Opened, Saved, VERSION_LIMIT, VERSION_PAUSE,
};
use crate::linking::{self, LinkMessage};
use crate::texts::Texts;

/// A text of a note: its links are units.
fn buffer(text: &str) -> TextBuffer {
    let buffer = TextBuffer::new(text);
    buffer.edit(|d| d.set_atoms(Rc::new(synordel_objects_ui::links::atoms)));
    buffer
}

/// A line with the names of its links blanked, as the editor styles it.
fn masked(line: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for link in synordel_objects_ui::links::find(line) {
        out.push_str(&line[at..link.range.start]);
        out.extend(link.name.bytes().map(|_| 'x'));
        at = link.range.end;
    }
    out.push_str(&line[at..]);
    out
}

/// Pause after which a new name is stored.
const NAME_PAUSE: Duration = Duration::from_millis(700);
/// Time until a failed attempt is repeated.
const RETRY: Duration = Duration::from_secs(2);
/// Drafts that are remembered.
const DRAFTS: usize = 4;
/// How long closing waits for the store before it asks.
const LAST_CHANCE: Duration = Duration::from_secs(4);

#[derive(Clone)]
pub enum Message {
    Connections,
    Opened(Result<Rc<Opened>, Problem>),
    /// The object has changed, by whomever.
    Seen(ObjectInfo),
    /// The object does not exist any more.
    Gone,
    Elsewhere(Result<Saved, Problem>),

    Edited,
    Journal,
    Journaled(Rc<str>, Result<bool, Problem>),
    Commit,
    Committed(Result<Kept, Problem>),
    /// Ctrl+S: a version now.
    Keep,

    Name(String),
    NameDone,
    StoreName,
    Named(String, Result<(), Problem>),

    Tick,
    /// The box of the task at this place was pressed.
    TickAt(usize),
    Make(Kind),

    Find(bool),
    Query(String),
    By(String),
    Next(Find),
    ReplaceOne,
    ReplaceAll,
    CloseFind,

    ShowVersions(bool),
    Versions(Result<Versions, Problem>),
    Look(u64),
    /// Position on the slider.
    Slide(usize),
    Seeing(u64, Result<Rc<str>, Problem>),
    BackToNow,
    Restore(VersionId),
    AskBranch(Option<VersionId>),
    BranchName(String),
    StartBranch,
    SwitchBranch(String),
    /// A restore or another branch: everything is different now.
    /// With the version that was current before.
    Turned(Turn, Result<(Saved, VersionId), Problem>),

    KeepMine,
    TakeTheirs,

    Closing,
    CloseAnyway,
    StayOpen,

    Link(LinkMessage),
}

/// What the user did with versions, for the report and its undo.
#[derive(Clone, Debug)]
pub enum Turn {
    Restored(u32),
    Branched(String, String),
    Switched(String, String),
    Undone,
    Adopted,
}

/// What is being asked.
pub enum Question {
    /// Name of a new branch and where it begins.
    Branch(String, VersionId),
    /// The text could not be stored; close nevertheless?
    Close,
}

#[derive(Default)]
pub struct Search {
    pub open: bool,
    pub replacing: bool,
    pub query: String,
    pub by: String,
    /// Number of the current match and of all.
    pub at: Option<(usize, usize)>,
    /// There is no match because all were replaced.
    pub replaced: bool,
}

/// An old version on screen.
pub struct Look {
    pub key: u64,
    pub text: Option<Result<TextBuffer, Problem>>,
    /// Lines that are not in the current text.
    pub other: Rc<Vec<String>>,
}

pub enum Phase {
    Opening,
    /// Started without an object.
    Empty,
    /// The object cannot be shown.
    Closed(Problem),
    Open,
}

/// What the store is doing for this note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Busy {
    No,
    Journal,
    Version,
    Other,
}

pub struct Note {
    pub(crate) connections: Connections,
    window: WindowHandle,
    link: Option<Link<DataObject>>,
    pub(crate) phase: Phase,
    pub(crate) buffer: TextBuffer,
    pub(crate) saved: Saved,
    /// Text that would survive the end of this component, `None` if a draft
    /// for an older version is in the store.
    safe: Option<Rc<str>>,
    /// The last texts sent as drafts, the newest first: a tick may be made
    /// into any of them.
    drafted: Vec<Rc<str>>,
    pub(crate) name: String,
    /// The user has typed a name that is not stored yet.
    name_open: bool,
    busy: Busy,
    /// A version is wanted as soon as the store is free.
    wanted: bool,
    /// Look at the object again when the store is free.
    look_again: bool,
    /// Since when there is text that is not in a draft, and in no version.
    unsafe_since: Option<i64>,
    changed_since: Option<i64>,
    /// Bytes of the text after the last change.
    length: usize,
    pub(crate) problem: Option<Problem>,
    /// Another version that does not fit to the own changes.
    pub(crate) conflict: Option<Saved>,
    pub(crate) gone: bool,
    pub(crate) search: Search,
    pub(crate) panel: bool,
    pub(crate) versions: Versions,
    pub(crate) look: Option<Look>,
    pub(crate) question: Option<Question>,
    closing: bool,
    /// Line to begin at, counted from 1, as given at the start.
    line: Option<i64>,
    pub(crate) links: linking::State,
}

impl Note {
    pub fn new(kit: &Kit) -> Note {
        let link = kit.document();
        let empty: Rc<str> = "".into();
        Note {
            connections: kit.connections().clone(),
            window: kit.window().clone(),
            phase: match link {
                Some(_) => Phase::Opening,
                None => Phase::Empty,
            },
            link,
            buffer: TextBuffer::new(""),
            saved: Saved {
                info: ObjectInfo::default(),
                text: empty.clone(),
                number: 0,
            },
            safe: Some(empty),
            drafted: Vec::new(),
            name: String::new(),
            name_open: false,
            busy: Busy::No,
            wanted: false,
            look_again: false,
            unsafe_since: None,
            changed_since: None,
            length: 0,
            problem: None,
            conflict: None,
            gone: false,
            search: Search::default(),
            panel: false,
            versions: Versions::default(),
            look: None,
            question: None,
            closing: false,
            line: match kit.startup().argument("line") {
                Some(Value::Int(line)) => Some(*line),
                _ => None,
            },
            links: linking::State::new(kit.link("links")),
        }
    }

    /// What the user sees.
    pub fn text(&self) -> Rc<str> {
        self.buffer.text().into()
    }

    pub(crate) fn is_open(&self) -> bool {
        matches!(self.phase, Phase::Open)
    }

    /// Whether the text differs from the last version.
    fn is_changed(&self) -> bool {
        self.buffer.text() != *self.saved.text
    }

    /// Whether the next start would find this text.
    fn is_safe(&self) -> bool {
        self.safe
            .as_deref()
            .is_some_and(|safe| self.buffer.text() == *safe)
    }

    /// Runs `work` as the one change of the object that is on its way.
    fn work<T: 'static, F: Future<Output = T> + 'static>(
        &mut self,
        busy: Busy,
        work: impl FnOnce(Link<DataObject>) -> F,
        message: impl FnOnce(T) -> Message + 'static,
    ) -> Task<Message> {
        let Some(link) = self.link.clone() else {
            return Task::none();
        };
        self.busy = busy;
        Task::perform(work(link), message)
    }

    // ---- opening ------------------------------------------------------------

    /// Loads the object with every new connection and follows its changes.
    fn follow(&self) -> Task<Message> {
        let Some(link) = &self.link else {
            return Task::none();
        };
        link.follow(|object: data_object::Client, sender| async move {
            let mut events = object.events();
            match keep::open(&object).await {
                Err(Problem::Store(error)) if error.is_disconnected() => return,
                opened => sender.send(Message::Opened(opened.map(Rc::new))),
            }
            while events.next().await.is_some() {
                match object.info().await {
                    Ok(info) => sender.send(Message::Seen(info)),
                    Err(CallError::Service(StoreError::NotFound)) => sender.send(Message::Gone),
                    Err(_) => return,
                }
            }
        })
    }

    fn opened(&mut self, opened: &Opened, cx: &Cx) -> Task<Message> {
        if self.is_open() {
            if self.busy != Busy::No {
                // A version is on its way through the restart.
                self.look_again = true;
                return Task::none();
            }
            // The store has restarted. The text here is newer than any draft,
            // and the object may have changed since this was read.
            return self.look_at_object().and(self.save_later());
        }
        self.phase = Phase::Open;
        self.saved = opened.saved.clone();
        // Names and texts are nobody's business but the user's.
        let draft = if opened.draft.is_some() {
            " with a draft"
        } else {
            ""
        };
        info!("opened version {}{draft}", self.saved.number);
        let text = opened.draft.as_ref().unwrap_or(&self.saved.text).clone();
        self.buffer = buffer(&text);
        if let Some(line) = self.line.take() {
            // The caret at its end, where one goes on writing.
            let at = edit::end_of_line(&text, line);
            self.buffer.edit(|d| d.select(TextSelection::at(at)));
        }
        self.length = text.len();
        self.safe = Some(text);
        self.name = self.saved.info.name.clone();
        self.window
            .set_object(Some(self.saved.info.id), glyph(&self.saved.info.kind));
        let mut task = Task::focus("text");
        if opened.draft.is_some() {
            self.changed_since = Some(cx.now);
            let t = Texts::new(cx.locale);
            let toast = Task::toast(Toast::new(t.draft_back()));
            task = task.and(toast).and(self.save_later());
        }
        if opened.stale {
            // Written like any draft, one without changes removes it.
            self.safe = None;
            task = task.and(self.save_later());
        }
        if let Some(theirs) = &opened.elsewhere {
            task = task.and(self.elsewhere(theirs.clone(), cx));
        }
        task.and(self.links_later())
    }

    // ---- saving -------------------------------------------------------------

    /// Timers after a change.
    fn save_later(&self) -> Task<Message> {
        if !self.is_open() || self.gone {
            return Task::none();
        }
        Task::after(JOURNAL_PAUSE, Message::Journal)
            .keyed("journal")
            .and(Task::after(VERSION_PAUSE, Message::Commit).keyed("version"))
    }

    fn edited(&mut self, cx: &Cx) -> Task<Message> {
        let grown = self.buffer.read().len().saturating_sub(self.length);
        self.buffer.edit(|d| edit::continue_list(d, grown));
        let choice = self.follow_typing((1..=4).contains(&grown));
        self.changed(cx).and(choice)
    }

    /// The text is another one now.
    pub(crate) fn changed(&mut self, cx: &Cx) -> Task<Message> {
        self.length = self.buffer.read().len();
        let links = self.links_later();
        let since = |since: &mut Option<i64>, limit: Duration| {
            let start = *since.get_or_insert(cx.now);
            cx.now.saturating_sub(start) >= limit.as_nanos() as i64
        };
        let mut task = self.save_later().and(links);
        // Whoever types without a pause is saved in between.
        if since(&mut self.changed_since, VERSION_LIMIT) {
            task = task.and(Task::message(Message::Commit));
        } else if since(&mut self.unsafe_since, JOURNAL_LIMIT) {
            task = task.and(Task::message(Message::Journal));
        }
        task
    }

    fn journal(&mut self) -> Task<Message> {
        if !self.is_open() || self.busy != Busy::No || self.gone || self.is_safe() {
            // When the store is free again it looks by itself.
            return Task::none();
        }
        let (base, text) = (self.saved.clone(), self.text());
        let written = text.clone();
        self.drafted.retain(|other| *other != text);
        self.drafted.insert(0, text.clone());
        self.drafted.truncate(DRAFTS);
        self.work(
            Busy::Journal,
            |link| async move { keep::journal(&link, &base, &text).await },
            |result| Message::Journaled(written, result),
        )
    }

    /// A version of the text as it is, if it has changed.
    fn commit(&mut self, cx: &Cx) -> Task<Message> {
        if !self.is_open() || self.gone {
            return Task::none();
        }
        if self.busy != Busy::No {
            self.wanted = true;
            return Task::none();
        }
        self.wanted = false;
        if self.conflict.is_some() {
            // No version before the user has chosen, but the draft is due.
            return self.journal();
        }
        if !self.is_changed() {
            // Typed and taken back: no version, and no draft either.
            self.changed_since = None;
            return self.journal();
        }
        let (base, text) = (self.saved.clone(), self.text());
        let message = difference::summary(&base.text, &text, cx.locale);
        self.changed_since = None;
        let drafted = self.is_safe();
        self.work(
            Busy::Version,
            move |link| async move {
                keep::commit_own(&link, &base, text, &message, drafted).await
            },
            Message::Committed,
        )
    }

    /// The store is free: what is next?
    fn go_on(&mut self, cx: &Cx) -> Task<Message> {
        self.busy = Busy::No;
        if self.look_again {
            self.look_again = false;
            return self.look_at_object();
        }
        if self.wanted {
            return self.commit(cx);
        }
        if !self.is_safe() {
            return Task::after(JOURNAL_PAUSE, Message::Journal).keyed("journal");
        }
        Task::none()
    }

    fn journaled(
        &mut self,
        text: Rc<str>,
        result: Result<bool, Problem>,
        cx: &Cx,
    ) -> Task<Message> {
        match result {
            Ok(true) => {
                debug!("draft written");
                self.safe = Some(text);
                self.unsafe_since = None;
                self.problem = None;
            }
            // Too much for a draft.
            Ok(false) => {
                self.ask_without_version();
                if self.conflict.is_some() {
                    // Nor can it become a version: trying again is no use.
                    self.busy = Busy::No;
                    return match core::mem::take(&mut self.look_again) {
                        true => self.look_at_object(),
                        false => Task::none(),
                    };
                }
                self.wanted = true;
            }
            Err(problem) => {
                let failed = self.failed(problem);
                self.ask_without_version();
                return failed;
            }
        }
        self.go_on(cx)
    }

    /// The draft was not written. If no version can follow, closing does not
    /// try the same again but asks.
    fn ask_without_version(&mut self) {
        if self.conflict.is_some() || !self.is_changed() {
            self.ask_to_close();
        }
    }

    /// The text cannot be stored now: the user decides whether to close.
    fn ask_to_close(&mut self) {
        if !self.gone && core::mem::take(&mut self.closing) {
            self.question = Some(Question::Close);
        }
    }

    /// The text is only here. Says so and tries again.
    fn failed(&mut self, problem: Problem) -> Task<Message> {
        self.busy = Busy::No;
        if problem == Problem::Store(CallError::Service(StoreError::NotFound)) {
            // No event tells about that.
            self.gone = true;
            return Task::none();
        }
        self.problem = Some(problem);
        Task::after(RETRY, Message::Commit).keyed("version")
    }

    fn committed(&mut self, result: Result<Kept, Problem>, cx: &Cx) -> Task<Message> {
        let follows;
        match result {
            Err(problem) => {
                self.changed_since.get_or_insert(cx.now);
                let failed = self.failed(problem);
                self.ask_to_close();
                return failed;
            }
            Ok(Kept::Elsewhere(theirs)) => {
                self.busy = Busy::No;
                let task = self.elsewhere(theirs, cx);
                // Joined, closing goes on; a question is shown first.
                if self.conflict.is_some() {
                    self.closing = false;
                }
                return task;
            }
            Ok(Kept::Version(saved)) => {
                info!("version {} saved", saved.number);
                follows = self.is_named_by_text();
                self.problem = None;
                self.safe = Some(saved.text.clone());
                self.take_info(&saved.info);
                self.saved = saved;
                self.unsafe_since = None;
                if self.is_changed() {
                    self.unsafe_since = Some(cx.now);
                    self.changed_since = Some(cx.now);
                }
            }
        }
        let name = match follows {
            true => self.name_by_text(),
            false => Task::none(),
        };
        let versions = self.load_versions();
        name.and(versions).and(self.go_on(cx))
    }

    // ---- changes of others --------------------------------------------------

    fn look_at_object(&mut self) -> Task<Message> {
        self.work(
            Busy::Other,
            |link| async move {
                let object = link.client().await;
                let object = object.ok_or(Problem::Store(CallError::Disconnected))?;
                keep::current(&object).await
            },
            Message::Elsewhere,
        )
    }

    fn take_info(&mut self, info: &ObjectInfo) {
        if !self.name_open {
            self.name = info.name.clone();
        }
        self.gone = false;
    }

    fn seen(&mut self, info: ObjectInfo) -> Task<Message> {
        if !self.is_open() {
            return Task::none();
        }
        self.take_info(&info);
        let other = info.head != self.saved.info.head || info.branch != self.saved.info.branch;
        if !other {
            self.saved.info = info;
            return Task::none();
        }
        let known = self.conflict.as_ref().map(|theirs| theirs.info.head);
        if known == Some(info.head) {
            return Task::none();
        }
        if self.busy != Busy::No {
            // Probably the own version; the answer is on its way.
            self.look_again = true;
            return Task::none();
        }
        self.look_at_object()
    }

    /// The object has another head: takes it over, or joins it with the own
    /// changes, or asks.
    fn elsewhere(&mut self, theirs: Saved, cx: &Cx) -> Task<Message> {
        self.take_info(&theirs.info);
        if theirs.info.head == self.saved.info.head {
            self.saved = theirs;
            return Task::none();
        }
        let ours = self.text();
        let is_changed = *ours != *self.saved.text;
        // A tick from the list of open tasks may rest on what was typed here
        // and is no version yet.
        let drafts = self.safe.iter().chain(&self.drafted);
        let ticked = drafts
            .filter_map(|draft| difference::transplant(draft, &theirs.text, &ours))
            .next();
        let merged = ticked.or_else(|| difference::merge(&self.saved.text, &ours, &theirs.text));
        let Some(merged) = merged else {
            self.conflict = Some(theirs);
            return Task::none();
        };
        self.conflict = None;
        let has_draft = self.safe.as_deref() != Some(&*self.saved.text);
        self.saved = theirs;
        self.buffer.edit(|d| edit::replace_whole(d, &merged));
        self.length = merged.len();
        let versions = self.load_versions().and(self.links_later());
        if !is_changed || !self.is_changed() {
            self.safe = (!has_draft).then(|| merged.into());
            self.changed_since = None;
            self.unsafe_since = None;
            // A draft that is left takes itself away.
            return versions.and(Task::message(Message::Journal));
        }
        // The draft is one of an old version now.
        self.safe = None;
        self.changed_since = Some(cx.now);
        self.unsafe_since = Some(cx.now);
        let t = Texts::new(cx.locale);
        Task::toast(Toast::new(t.merged()).icon("info"))
            .and(versions)
            .and(self.save_later())
            .and(Task::message(Message::Journal))
    }

    // ---- name ---------------------------------------------------------------

    /// Whether the note is called like its first line, or will be: then the
    /// name is not shown a second time above the text.
    pub(crate) fn is_named_by_text(&self) -> bool {
        let is_name = |text: &str| markup::title(text).as_ref() == Some(&self.name);
        let own = keep::is_unnamed(&self.name) || is_name(&self.saved.text);
        !self.name_open && (own || is_name(&self.buffer.text()))
    }

    /// Such a note goes on being called like its first line.
    fn name_by_text(&mut self) -> Task<Message> {
        let Some(name) = markup::title(&self.saved.text) else {
            return Task::none();
        };
        self.name = name;
        self.name_open = true;
        self.store_name()
    }

    fn store_name(&mut self) -> Task<Message> {
        let name = self.name.trim().to_string();
        let Some(link) = self.link.clone().filter(|_| self.name_open) else {
            return Task::none();
        };
        if name.is_empty() || name == self.saved.info.name {
            // A name cannot be taken away.
            self.name = self.saved.info.name.clone();
            self.name_open = false;
            return Task::none();
        }
        let sent = name.clone();
        let stored = async move { keep::rename(&link, &sent).await };
        Task::perform(stored, |result| Message::Named(name, result)).keyed("name")
    }

    // ---- versions -----------------------------------------------------------

    fn load_versions(&self) -> Task<Message> {
        let Some(link) = self.link.clone().filter(|_| self.panel) else {
            return Task::none();
        };
        let load = async move {
            let load = link.call(|object| async move {
                let info = object.info().await?;
                Versions::load(&object, &info).await
            });
            load.await.map_err(Problem::from)
        };
        Task::perform(load, Message::Versions).keyed("versions")
    }

    fn look(&mut self, key: u64) -> Task<Message> {
        let version = self.versions.by_key(key).map(|v| v.info.id);
        let (Some(version), Some(link)) = (version, self.link.clone()) else {
            return Task::none();
        };
        if version == self.versions.head {
            self.look = None;
            return Task::none();
        }
        // The old picture stays until the new text is here.
        let before = self.look.take();
        self.look = Some(Look {
            key,
            text: before.as_ref().and_then(|look| look.text.clone()),
            other: before.map(|look| look.other).unwrap_or_default(),
        });
        let read = async move {
            // Sliding over many versions reads only where it stops.
            sleep(Duration::from_millis(30)).await;
            let object = link.client().await;
            let object = object.ok_or(Problem::Store(CallError::Disconnected))?;
            let text = content::text(&object, Some(version), keep::MAX_TEXT).await?;
            Ok(text.into())
        };
        Task::perform(read, move |result| Message::Seeing(key, result)).keyed("look")
    }

    /// Runs something that changes what the current version is. The text of
    /// the user becomes a version before.
    fn turn<F: Future<Output = Result<Saved, Problem>> + 'static>(
        &mut self,
        turn: Turn,
        cx: &Cx,
        work: impl FnOnce(Link<DataObject>) -> F + 'static,
    ) -> Task<Message> {
        if !self.is_open() || self.conflict.is_some() {
            return Task::none();
        }
        let locale = cx.locale;
        let is_kept = self.is_safe() && !self.is_changed();
        let drafted = self.is_safe();
        let open = (!is_kept).then(|| (self.saved.clone(), self.text()));
        self.work(
            Busy::Other,
            |link| async move {
                match open {
                    // Taken back, but the draft is still there.
                    Some((base, text)) if text == base.text => {
                        keep::journal(&link, &base, &text).await?;
                    }
                    Some((base, text)) => {
                        let message = difference::summary(&base.text, &text, locale);
                        let kept = keep::commit_own(&link, &base, text, &message, drafted).await?;
                        if let Kept::Elsewhere(_) = kept {
                            let conflict = CallError::Service(StoreError::Conflict);
                            return Err(Problem::Store(conflict));
                        }
                    }
                    None => {}
                }
                let object = link.client().await;
                let object = object.ok_or(Problem::Store(CallError::Disconnected))?;
                let before = object.info().await?.head;
                Ok((work(link).await?, before))
            },
            |result| Message::Turned(turn, result),
        )
    }

    fn turned(
        &mut self,
        turn: Turn,
        result: Result<(Saved, VersionId), Problem>,
        cx: &Cx,
    ) -> Task<Message> {
        self.busy = Busy::No;
        let (saved, before) = match result {
            Ok(done) => done,
            Err(problem) => {
                let sentence = problem.explain(cx.locale);
                return Task::toast(Toast::problem(sentence)).and(self.look_at_object());
            }
        };
        self.conflict = None;
        self.look = None;
        self.take_info(&saved.info);
        self.buffer.edit(|d| edit::replace_whole(d, &saved.text));
        self.length = saved.text.len();
        self.safe = Some(saved.text.clone());
        self.saved = saved;
        self.look_again = false;
        self.changed_since = None;
        self.unsafe_since = None;
        let t = Texts::new(cx.locale);
        let undo = t.undo();
        info!("version {} is current now", self.saved.number);
        let toast = match turn {
            Turn::Restored(number) => {
                Some(Toast::new(t.restored(number.into())).action(undo, Message::Restore(before)))
            }
            Turn::Branched(name, before) => {
                Some(Toast::new(t.branched(&name)).action(undo, Message::SwitchBranch(before)))
            }
            Turn::Switched(name, before) => Some(
                Toast::new(t.switched(branch_name(&name, cx.locale)))
                    .action(undo, Message::SwitchBranch(before)),
            ),
            Turn::Adopted => Some(Toast::new(t.adopted())),
            Turn::Undone => None,
        };
        let toast = toast.map_or(Task::none(), Task::toast);
        let versions = self.load_versions().and(self.links_later());
        toast.and(versions).and(Task::focus("text"))
    }

    // ---- searching ----------------------------------------------------------

    fn find(&mut self, direction: Find) {
        let query = self.search.query.clone();
        self.search.replaced = false;
        self.search.at = match query.is_empty() {
            true => None,
            false => self.buffer.edit(|d| d.find(&query, direction)),
        };
    }

    // ---- the end ------------------------------------------------------------

    /// Goes if the next start finds everything as it is now, otherwise writes
    /// it first. Runs again after each answer of the store until it goes, asks
    /// or something is in the way.
    fn close(&mut self, cx: &Cx) -> Task<Message> {
        let is_lost = self.gone || !self.is_open();
        // In a conflict both sides are kept: the next start asks for the draft.
        let is_kept = self.is_safe() && (self.conflict.is_some() || !self.is_changed());
        if is_lost || is_kept && self.busy == Busy::No {
            self.closing = false;
            return self.close_with_name();
        }
        let begins = !core::mem::replace(&mut self.closing, true);
        let work = match self.conflict {
            Some(_) => self.journal(),
            None => self.commit(cx),
        };
        if !begins {
            return work;
        }
        work.and(Task::after(LAST_CHANCE, Message::Closing).keyed("closing"))
    }

    /// Goes, after the last letters of the name.
    fn close_with_name(&mut self) -> Task<Message> {
        let name = self.name.trim().to_string();
        let is_known = name.is_empty() || name == self.saved.info.name;
        let Some(link) = self.link.clone().filter(|_| self.name_open && !is_known) else {
            return Task::close();
        };
        let stored = async move {
            let _ = timeout(LAST_CHANCE, keep::rename(&link, &name)).await;
        };
        Task::perform(stored, |()| Message::CloseAnyway)
    }

    /// Second line of the title bar.
    fn subtitle(&self, locale: Locale) -> String {
        let t = Texts::new(locale);
        if !self.is_open() {
            return String::new();
        }
        let version = self.saved.number.into();
        if self.gone {
            t.state_gone().into()
        } else if self.problem.is_some() {
            t.state_unsaved(version)
        } else if self.conflict.is_some() {
            t.state_conflict(version)
        } else if *self.text() == *self.saved.text {
            t.state_saved(version)
        } else if self.is_safe() {
            t.state_draft(version)
        } else {
            t.state_changed(version)
        }
    }

    fn react(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        let t = Texts::new(cx.locale);
        let turns = matches!(
            message,
            Message::Restore(_)
                | Message::StartBranch
                | Message::SwitchBranch(_)
                | Message::KeepMine
                | Message::TakeTheirs
        );
        if turns && self.busy != Busy::No {
            // Something is just being written: a few milliseconds.
            return Task::after(Duration::from_millis(30), message).keyed("turn");
        }
        match message {
            Message::Connections => {}
            Message::Opened(Ok(opened)) => return self.opened(&opened, cx),
            Message::Opened(Err(problem)) => {
                if self.is_open() {
                    self.problem = Some(problem);
                } else {
                    self.phase = Phase::Closed(problem);
                }
            }
            Message::Seen(info) => return self.seen(info),
            Message::Gone => self.gone = true,
            Message::Elsewhere(result) => {
                self.busy = Busy::No;
                let task = match result {
                    Ok(theirs) => self.elsewhere(theirs, cx),
                    // The next event or the next version tells more.
                    Err(_) => Task::none(),
                };
                return task.and(self.go_on(cx));
            }

            Message::Edited => return self.edited(cx),
            Message::Journal => return self.journal(),
            Message::Journaled(text, result) => {
                return self.journaled(text, result, cx);
            }
            Message::Commit | Message::Keep => return self.commit(cx),
            Message::Committed(result) => return self.committed(result, cx),

            Message::Name(name) => {
                self.name = name;
                self.name_open = true;
                return Task::after(NAME_PAUSE, Message::StoreName).keyed("name-pause");
            }
            Message::NameDone => return self.store_name().and(Task::focus("text")),
            Message::StoreName => return self.store_name(),
            Message::Named(name, result) => match result {
                Ok(()) => {
                    // More may have been typed since.
                    self.name_open = self.name.trim() != name;
                    self.saved.info.name = name;
                }
                Err(problem) => {
                    let sentence = problem.explain(cx.locale);
                    return Task::toast(Toast::problem(sentence));
                }
            },

            Message::Tick => {
                self.buffer.edit(edit::tick);
                return self.changed(cx).and(Task::focus("text"));
            }
            Message::TickAt(at) => {
                self.buffer.edit(|d| edit::tick_at(d, at));
                return self.changed(cx).and(Task::focus("text"));
            }
            Message::Make(kind) => {
                self.buffer.edit(|d| edit::toggle(d, kind));
                return self.changed(cx).and(Task::focus("text"));
            }

            Message::Find(replacing) => {
                let selected = self.buffer.read().selected_text();
                if !selected.is_empty() && !selected.contains('\n') {
                    self.search.query = selected;
                }
                self.look = None;
                self.search.open = true;
                self.search.replacing = replacing || self.search.replacing;
                self.find(Find::Here);
                return Task::focus("query");
            }
            Message::Query(query) => {
                self.search.query = query;
                self.find(Find::Here);
            }
            Message::By(by) => self.search.by = by,
            Message::Next(direction) => self.find(direction),
            Message::ReplaceOne => {
                let Search { query, by, .. } = &self.search;
                let done = self.buffer.edit(|d| edit::replace_match(d, query, by));
                self.find(Find::Next);
                if done {
                    return self.changed(cx);
                }
            }
            Message::ReplaceAll => {
                let Search { query, by, .. } = &self.search;
                let count = self.buffer.edit(|d| edit::replace_all(d, query, by));
                self.find(Find::Here);
                self.search.replaced = count > 0;
                if count > 0 {
                    let toast = Toast::new(t.finder_replaced(count as i64));
                    return self.changed(cx).and(Task::toast(toast));
                }
            }
            Message::CloseFind => {
                self.search.open = false;
                self.search.replacing = false;
                return Task::focus("text");
            }

            Message::ShowVersions(show) => {
                self.panel = show;
                self.look = None;
                if show {
                    // What is on screen should be in the list, too.
                    let commit = self.commit(cx);
                    return self.load_versions().and(commit);
                }
                return Task::focus("text");
            }
            Message::Versions(Ok(versions)) => {
                self.versions = versions;
                let gone = self.look.as_ref().map(|look| look.key);
                if gone.is_some_and(|key| self.versions.by_key(key).is_none()) {
                    self.look = None;
                }
            }
            Message::Versions(Err(problem)) => {
                return Task::toast(Toast::problem(problem.explain(cx.locale)));
            }
            Message::Look(key) => return self.look(key),
            Message::Slide(index) => {
                let key = self.versions.history().get(index).map(|v| v.key());
                return key.map_or(Task::none(), |key| self.look(key));
            }
            Message::Seeing(key, result) => {
                let now = self.text();
                let Some(look) = self.look.as_mut().filter(|look| look.key == key) else {
                    return Task::none();
                };
                if let Ok(text) = &result {
                    let split = |text: &'_ str| -> Vec<String> {
                        text.split('\n').map(String::from).collect()
                    };
                    let (now, old) = (split(&now), split(text));
                    let (a, b): (Vec<&str>, Vec<&str>) = (
                        now.iter().map(String::as_str).collect(),
                        old.iter().map(String::as_str).collect(),
                    );
                    let other = difference::hunks(&a, &b).into_iter();
                    let other = other.flat_map(|hunk| b[hunk.new].to_vec());
                    // As the styles see them: what a link says is not
                    // structure.
                    look.other = Rc::new(
                        other
                            .filter(|line| !line.trim().is_empty())
                            .map(masked)
                            .collect(),
                    );
                }
                look.text = Some(result.map(|text| buffer(&text)));
            }
            Message::BackToNow => {
                self.look = None;
                return Task::focus("text");
            }
            Message::Restore(version) => {
                let number = self.versions.list.iter().find(|v| v.info.id == version);
                let number = number.map(|version| version.number);
                // After "undo" nothing has to be said.
                let turn = match number.filter(|_| self.look.is_some()) {
                    Some(number) => Turn::Restored(number),
                    None => Turn::Undone,
                };
                let message = match number {
                    Some(number) => t.restored_message(number.into()),
                    None => String::new(),
                };
                return self.turn(turn, cx, move |link| async move {
                    keep::restore(&link, version, &message).await
                });
            }
            Message::AskBranch(version) => {
                let version = version.unwrap_or(self.saved.info.head);
                self.question = Some(Question::Branch(String::new(), version));
            }
            Message::BranchName(new) => {
                if let Some(Question::Branch(name, _)) = &mut self.question {
                    *name = new;
                }
            }
            Message::StartBranch => {
                let Some(Question::Branch(name, version)) = self.question.take() else {
                    return Task::none();
                };
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Task::none();
                }
                if name == MAIN || self.versions.branches.contains(&name) {
                    return Task::toast(Toast::problem(t.branch_exists(name)));
                }
                let turn = Turn::Branched(name.clone(), self.saved.info.branch.clone());
                return self.turn(turn, cx, move |link| async move {
                    keep::branch(&link, &name, Some(version)).await
                });
            }
            Message::SwitchBranch(name) => {
                if name == self.saved.info.branch {
                    return Task::none();
                }
                let turn = Turn::Switched(name.clone(), self.saved.info.branch.clone());
                return self.turn(turn, cx, move |link| async move {
                    keep::branch(&link, &name, None).await
                });
            }
            Message::Turned(turn, result) => return self.turned(turn, result, cx),

            Message::KeepMine => {
                let Some(theirs) = self.conflict.take() else {
                    return Task::none();
                };
                self.saved = theirs;
                self.safe = None;
                return self.commit(cx);
            }
            Message::TakeTheirs => {
                let Some(theirs) = self.conflict.clone() else {
                    return Task::none();
                };
                let ours = self.text();
                let messages = (t.own_version(), t.other_version());
                return self.work(
                    Busy::Other,
                    |link| async move {
                        let before = theirs.info.head;
                        match keep::adopt(&link, &theirs, ours, messages).await? {
                            Kept::Version(saved) => Ok((saved, before)),
                            Kept::Elsewhere(_) => {
                                let conflict = CallError::Service(StoreError::Conflict);
                                Err(Problem::Store(conflict))
                            }
                        }
                    },
                    |result| Message::Turned(Turn::Adopted, result),
                );
            }

            Message::Closing => {
                if self.closing {
                    self.closing = false;
                    self.question = Some(Question::Close);
                }
            }
            Message::CloseAnyway => return Task::close(),
            Message::StayOpen => self.question = None,
            Message::Link(message) => return self.link_message(message, cx),
        }
        Task::none()
    }
}

impl App for Note {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        self.connections
            .watch(Message::Connections)
            .and(self.follow())
            .and(self.follow_links())
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        crate::view::view(self, cx)
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        let mut task = self.react(message, cx);
        if self.closing && self.busy == Busy::No {
            task = task.and(self.close(cx));
        }
        task
    }

    fn title(&self, cx: &Cx) -> Option<String> {
        // Asked for whenever something is different, also the language.
        self.window.set_subtitle(&self.subtitle(cx.locale));
        let name = self.name.trim();
        Some(if name.is_empty() {
            Texts::new(cx.locale).title().into()
        } else {
            name.into()
        })
    }

    fn close_requested(&mut self, cx: &Cx) -> Task<Message> {
        self.close(cx)
    }
}
