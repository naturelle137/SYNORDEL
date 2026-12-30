//! State and messages.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::actions::{ActionDescriptor, Actions};
use synordel_appkit::contracts::common::{ObjectId, Size, Value, ValueType};
use synordel_appkit::contracts::storage::object_store::{Access, Medium, Place as Medial};
use synordel_appkit::contracts::storage::{
    DataObject, ObjectInfo, ObjectStore, Query, Relation, StoreError, VersionId, data_object,
};
use synordel_appkit::ui::*;
use synordel_appkit::{
    ActionList, ActionPrompt, Connections, Explain, Kit, Link, PromptInput, WindowHandle,
    follow_actions, values,
};
use synordel_i18n::{Language, Locale};
use synordel_idl::CallError;
use synordel_objects_ui::content::{self, Decoded, Decoders, Problem};
use synordel_objects_ui::drag::Drag;
use synordel_objects_ui::links;
use synordel_objects_ui::places::{Places, TILE, key};
use synordel_objects_ui::search::Wanted;
use synordel_objects_ui::versions::Versions;
use synordel_rt::time::sleep;

use crate::act::{self, Call, Done, Undo, objects, property, text};
use crate::exchange::{self, Listing, Outside};
use crate::library::{COLLECTION, CONTAINS, CONTEXT, Changed, Library, follow, is_container};
use crate::place::{COLUMNS, Column, LOOKS, Look, Place, order};
use crate::tasks::Tasks;
use crate::texts::Texts;
use crate::view;

/// Pause after which typed letters are searched.
const SEARCH_PAUSE: Duration = Duration::from_millis(80);
/// Results of a search, and how many get an excerpt.
const MOST_FOUND: u32 = 200;
const EXCERPTS: usize = 40;
/// Part of a text that is searched for the excerpt, and shown as a preview.
const EXCERPT_FROM: u32 = 60 << 10;
const PREVIEW_FROM: u32 = 2 << 10;
/// Members whose relations are read for the lines in a field.
const MOST_LINES: usize = 200;
/// Largest text of an old version that is shown.
const MAX_TEXT: u64 = 1 << 20;
/// Drop target for Recovery. Numbers of objects are random, this one is not.
pub const RECOVERY_TARGET: u64 = 1;
/// Drop targets for the folder of the PC, and for files dragged out of it.
pub const EXPORT_TARGET: u64 = 2;
pub const IMPORT_TARGET: u64 = 3;
/// Results with an excerpt in the picker of objects.
const PICKED: usize = 200;

#[derive(Clone, Debug, Default)]
pub struct Found {
    pub query: String,
    pub objects: Vec<Rc<ObjectInfo>>,
    pub excerpts: BTreeMap<ObjectId, String>,
}

#[derive(Clone)]
pub enum Preview {
    Text(TextBuffer),
    Picture(Decoded),
    Problem(Problem),
    /// Kinds that cannot be shown.
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Overview,
    Versions,
    Relations,
}

pub const TABS: [Tab; 3] = [Tab::Overview, Tab::Versions, Tab::Relations];

#[derive(Clone)]
pub enum Message {
    Connections,
    Library(Rc<Library>, Changed),
    Medium(Rc<Medium>),
    Actions(ActionList),
    /// The collection this window was opened for.
    Start(ObjectId),

    Go(Place),
    /// The open tasks of the notes are up to date.
    TasksRead,
    /// Only those of the current context.
    TaskScope(bool),
    SelectTask(Selection),
    TickTask(usize),
    /// The note of a row, at its line.
    OpenTask(usize),
    /// What the folder of the host holds now.
    Folder(Rc<Listing>),
    ReadFolder,
    SelectFiles(Selection),
    /// The button went down on a file of the folder.
    PressFile(usize, Modifiers),
    /// The chosen files of the folder, or all of them.
    Import,
    ImportFile(usize),
    Back,
    Forward,
    Look(Look),
    Sort(usize, bool),
    Panel(bool),

    Select(Selection),
    /// Numbers of tiles in a field.
    Tiles(Vec<u64>),
    Press(usize, Modifiers),
    Click(usize),
    SelectAll,
    Choose(ObjectId),
    /// Double click or Enter.
    Open(ObjectId),
    OpenIndex(usize),
    Moved(Vec<(u64, i32, i32)>),
    Dropped(u64),
    /// Put in the middle of the graph.
    Center(ObjectId),
    ShowGraph(ObjectId),

    /// To the field, with what is in it marked.
    Find,
    Search(String),
    /// From the field on into what was found.
    Results,
    Scope(bool),
    SearchNow,
    Found(Rc<Found>),
    Excerpts(Rc<Found>),
    LeaveSearch,

    NewNote,
    NewCollection,
    Act(Rc<ActionDescriptor>),
    /// A call that needs nothing more.
    Do(Call),
    Done(Rc<Done>, After),
    Undo,
    UndoThis(Undo),
    Undone(Undo, Result<String, String>),
    Discard,
    AskErase(Vec<ObjectId>),

    Prompt(PromptInput),
    PromptObjects(usize, Rc<Vec<ObjectInfo>>),
    PromptRun,
    Pick(Purpose),
    PickQuery(String),
    PickSelect(usize),
    PickKind(String),
    PickRun,
    CloseQuestion,

    Tab(Tab),
    Preview(ObjectId, Rc<Preview>),
    Versions(ObjectId, Rc<Versions>),
    Version(u64),
    /// Asks for the name of a branch that begins at this version.
    StartBranch(VersionId),
    VersionText(u64, Rc<Preview>),
    Relations(Rc<Vec<(ObjectId, Rc<Vec<Relation>>)>>),
    Remove(Relation),

    Rename,
    Name(String),
    NameDone,
    NewTag(String),
    TagDone,
    Edit(String),
    EditText(String),
    EditDone,
    EditCancel,
}

/// What follows after a change.
#[derive(Clone, Debug, PartialEq)]
pub enum After {
    Nothing,
    /// Opens what was made.
    Open,
    /// Selects what was made.
    Select,
    /// Offers to show what there is already.
    Offer,
    /// Puts what was made into this context, and opens it.
    Gather(ObjectId),
    /// Puts what an import has brought into this context.
    Into(ObjectId),
}

/// Why an object is chosen from a list.
#[derive(Clone, Debug, PartialEq)]
pub enum Purpose {
    /// A collection for these objects.
    Gather(Vec<ObjectId>),
    /// Another object this one belongs with.
    Relate(ObjectId),
}

pub struct Picker {
    pub purpose: Purpose,
    pub query: String,
    /// What fits, best first.
    pub found: Rc<Vec<Rc<ObjectInfo>>>,
    pub chosen: Option<usize>,
    /// Kind of a relation, in the words of the user.
    pub kind: String,
}

pub enum Question {
    Prompt(ActionPrompt),
    Picker(Picker),
}

/// Property or name being edited.
#[derive(Clone, Debug, PartialEq)]
pub struct Editing {
    pub name: String,
    pub text: String,
    pub problem: bool,
}

pub struct ObjectSpace {
    pub(crate) connections: Connections,
    window: WindowHandle,
    store: Link<ObjectStore>,
    actions: Link<Actions>,
    decoders: Decoders,
    document: Option<Link<DataObject>>,
    language: Language,

    pub(crate) library: Option<Rc<Library>>,
    pub(crate) medium: Option<Rc<Medium>>,
    pub(crate) descriptors: ActionList,
    pub(crate) outside: Outside,
    pub(crate) tasks: Tasks,

    pub(crate) place: Place,
    past: Vec<Place>,
    future: Vec<Place>,
    looks: BTreeMap<Place, Look>,
    pub(crate) sort: (Column, bool),
    /// Objects of the place in their order.
    pub(crate) rows: Rc<Vec<Rc<ObjectInfo>>>,
    pub(crate) selection: Selection,
    /// The keyboard goes to the results as soon as they are there.
    to_results: bool,
    /// Something new that is selected as soon as it is here.
    expected: Option<ObjectId>,
    /// Middle of the graph.
    pub(crate) center: Option<ObjectId>,
    /// Places that are on their way into the store.
    placing: Option<(ObjectId, Places)>,
    pub(crate) drag: Drag,
    pub(crate) panel: bool,

    pub(crate) query: String,
    /// Search only in the current collection.
    pub(crate) here: bool,
    pub(crate) found: Option<Rc<Found>>,

    pub(crate) relations: BTreeMap<ObjectId, Rc<Vec<Relation>>>,
    pub(crate) tab: Tab,
    pub(crate) preview: Option<(ObjectId, Rc<Preview>)>,
    pub(crate) versions: Option<(ObjectId, Rc<Versions>)>,
    /// Old version on screen.
    pub(crate) version: Option<(u64, Option<Rc<Preview>>)>,
    pub(crate) name: Option<String>,
    pub(crate) tag: String,
    pub(crate) editing: Option<Editing>,

    pub(crate) question: Option<Question>,
    /// Version a branch is to begin at, while its name is asked for.
    branching: Option<VersionId>,
    undo: Vec<Undo>,
}

impl ObjectSpace {
    pub fn new(kit: &Kit) -> ObjectSpace {
        ObjectSpace {
            connections: kit.connections().clone(),
            window: kit.window().clone(),
            store: kit.link("storage"),
            actions: kit.link("actions"),
            decoders: Decoders::new(kit),
            document: kit.document(),
            language: Language::default(),
            library: None,
            medium: None,
            descriptors: ActionList::default(),
            outside: Outside::new(kit.startup().service("exchange")),
            tasks: Tasks::default(),
            place: Place::All,
            past: Vec::new(),
            future: Vec::new(),
            looks: BTreeMap::new(),
            sort: (Column::Name, true),
            rows: Rc::default(),
            selection: Selection::none(),
            to_results: false,
            expected: None,
            center: None,
            placing: None,
            drag: Drag::default(),
            panel: true,
            query: String::new(),
            here: false,
            found: None,
            relations: BTreeMap::new(),
            tab: Tab::Overview,
            preview: None,
            versions: None,
            version: None,
            name: None,
            tag: String::new(),
            editing: None,
            question: None,
            branching: None,
            undo: Vec::new(),
        }
    }

    // ---- what is shown ------------------------------------------------------

    pub fn look(&self) -> Look {
        let own = self.looks.get(&self.place).copied();
        own.unwrap_or_else(|| self.place.look())
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.is_searching() || !self.past.is_empty()
    }

    pub fn is_searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// What the selection is about: results of a search or the place.
    pub(crate) fn shown(&self) -> Rc<Vec<Rc<ObjectInfo>>> {
        if self.is_searching() {
            let found = self.found.as_ref();
            return Rc::new(found.map(|found| found.objects.clone()).unwrap_or_default());
        }
        self.rows.clone()
    }

    pub(crate) fn selected(&self) -> Vec<Rc<ObjectInfo>> {
        let shown = self.shown();
        let chosen = self.selection.iter().filter_map(|index| shown.get(index));
        chosen.cloned().collect()
    }

    fn selected_ids(&self) -> Vec<ObjectId> {
        self.selected().iter().map(|info| info.id).collect()
    }

    /// The object the details are about: the selected one, or the collection
    /// that is open.
    pub(crate) fn subject(&self) -> Option<Rc<ObjectInfo>> {
        match self.selected().as_slice() {
            [one] => Some(one.clone()),
            [] if !self.is_searching() => match (self.look(), self.center, self.place) {
                (Look::Graph, Some(center), _) => self.library.as_ref()?.get(&center).cloned(),
                (_, _, Place::In(id)) => self.library.as_ref()?.get(&id).cloned(),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn places(&self, collection: &ObjectInfo) -> Places {
        match &self.placing {
            Some((id, places)) if *id == collection.id => places.clone(),
            _ => Places::of(collection),
        }
    }

    fn select_ids(&mut self, wanted: &[ObjectId]) {
        let mut selection = Selection::none();
        for (index, info) in self.shown().iter().enumerate() {
            if wanted.contains(&info.id) {
                selection.toggle(index);
            }
        }
        self.selection = selection;
    }

    /// Fills the rows again and keeps the selection on its objects. If they are
    /// gone it goes on to the next one, so that Delete works again and again.
    fn arrange_rows(&mut self) {
        let selected = self.selected_ids();
        let row = self.selection.caret();
        let caret = row.and_then(|at| self.shown().get(at).map(|i| i.id));
        if let Some(library) = &self.library {
            self.rows = Rc::new(self.place.objects(library, self.sort));
            if self.look() == Look::Days {
                let mut rows = (*self.rows).clone();
                order(&mut rows, (Column::Modified, false));
                self.rows = Rc::new(rows);
            }
        }
        self.select_ids(&selected);
        if let Some(at) = caret.and_then(|id| self.shown().iter().position(|i| i.id == id))
            && self.selection.contains(at)
        {
            self.selection.set_caret(at);
        }
        let in_rows = matches!(self.look(), Look::List | Look::Days);
        if let Some(row) = row.filter(|_| in_rows && self.selection.is_empty())
            && let Some(last) = self.shown().len().checked_sub(1)
        {
            self.selection = Selection::single(row.min(last));
        }
    }

    // ---- moving around ------------------------------------------------------

    fn enter(&mut self, place: Place) -> Task<Message> {
        self.place = place;
        // The desktop finds this window again by the collection it shows.
        let shown = match place {
            Place::In(id) => Some(id),
            _ => None,
        };
        self.window.set_object(shown, "object-space");
        self.query.clear();
        self.found = None;
        self.here = false;
        self.selection = Selection::none();
        self.center = match place {
            Place::In(id) => Some(id),
            _ => None,
        };
        self.outside.selection = Selection::none();
        self.tasks.selection = Selection::none();
        self.arrange_rows();
        let folder = match place {
            Place::Exchange => self.read_folder(),
            _ => Task::cancel("folder"),
        };
        let folder = match place {
            Place::Tasks => folder.and(self.read_tasks()).and(Task::focus("center")),
            _ => folder,
        };
        folder.and(self.after_selection()).and(self.load_lines())
    }

    fn go(&mut self, place: Place) -> Task<Message> {
        if place == self.place && !self.is_searching() {
            return Task::none();
        }
        if place != self.place {
            self.past.push(self.place);
            self.future.clear();
        }
        self.enter(place)
    }

    /// Reads the notes that are new or have changed.
    fn read_tasks(&mut self) -> Task<Message> {
        let Some(library) = self.library.clone() else {
            return Task::none();
        };
        // What is gone or ticked in the meantime shows at once.
        self.tasks.arrange(&library);
        let (link, index) = (self.store.clone(), self.tasks.index.clone());
        let read = async move {
            if let Some(store) = link.client().await {
                let notes = crate::tasks::notes(&library);
                index.keep(notes.clone());
                index.update(&store, notes, "object-space").await;
            }
        };
        Task::perform(read, |()| Message::TasksRead).keyed("tasks")
    }

    fn read_folder(&self) -> Task<Message> {
        let list = exchange::list(self.outside.service());
        Task::perform(list, |listing| Message::Folder(Rc::new(listing))).keyed("folder")
    }

    /// Imports the files at these paths.
    fn import(&self, paths: Vec<String>) -> Task<Message> {
        if paths.is_empty() {
            return Task::none();
        }
        let call = Call::new("exchange.import", [exchange::chosen_files(paths)]);
        self.run(call, After::Offer)
    }

    /// Files of the folder were dragged onto a place of the sidebar.
    fn import_onto(&mut self, target: u64) -> Task<Message> {
        let files = self
            .outside
            .chosen()
            .filter(|f| exchange::can_be_imported(f));
        let paths: Vec<String> = files.map(|file| file.path.clone()).collect();
        if paths.is_empty() || target == RECOVERY_TARGET || target == EXPORT_TARGET {
            return Task::none();
        }
        let library = self.library.clone().unwrap_or_default();
        let found = library.members.keys().find(|id| key(id) == target);
        let container = found.and_then(|id| library.get(id));
        let mut arguments = Vec::from([exchange::chosen_files(paths)]);
        let after = match container {
            Some(info) if info.kind == COLLECTION => {
                arguments.push(property("collection", Value::Object(info.id)));
                After::Offer
            }
            Some(info) => After::Into(info.id),
            None if target == IMPORT_TARGET => After::Offer,
            None => return Task::none(),
        };
        self.run(Call::new("exchange.import", arguments), after)
    }

    /// Opens an object: a collection here, everything else in its application.
    fn open(&mut self, id: ObjectId) -> Task<Message> {
        let Some(info) = self.library.as_ref().and_then(|l| l.get(&id)) else {
            return Task::none();
        };
        if info.recovery {
            return Task::none();
        }
        if is_container(&info.kind) {
            return self.go(Place::In(id));
        }
        self.run(Call::new("object.open", [objects(&[id])]), After::Nothing)
    }

    // ---- loading ------------------------------------------------------------

    fn follow_store(&self) -> Task<Message> {
        self.store.follow(|store, sender| async move {
            let (changes, medium) = (sender.clone(), sender);
            follow(
                store,
                move |library, changed| changes.send(Message::Library(library, changed)),
                move |found| medium.send(Message::Medium(Rc::new(found))),
            )
            .await;
        })
    }

    /// Relations for the lines of a field or graph, as far as they are not
    /// known.
    fn load_lines(&self) -> Task<Message> {
        let mut wanted: Vec<ObjectId> = Vec::new();
        match (self.look(), self.place) {
            (Look::Field, Place::In(_)) => {
                wanted.extend(self.rows.iter().take(MOST_LINES).map(|info| info.id));
            }
            (Look::Graph, _) => {
                let selected = self.selected_ids();
                wanted.extend(self.center.or(selected.first().copied()));
            }
            _ => {}
        }
        if let Some(subject) = self.subject() {
            wanted.push(subject.id);
        }
        wanted.retain(|id| !self.relations.contains_key(id));
        wanted.sort();
        wanted.dedup();
        self.read_relations(wanted)
    }

    fn read_relations(&self, wanted: Vec<ObjectId>) -> Task<Message> {
        if wanted.is_empty() {
            return Task::none();
        }
        let link = self.store.clone();
        let read = async move {
            let mut found = Vec::new();
            for id in wanted {
                let relations = link
                    .call(|store| async move { store.relations(id).await })
                    .await;
                found.push((id, Rc::new(relations.unwrap_or_default())));
            }
            found
        };
        Task::perform(read, |found| Message::Relations(Rc::new(found)))
    }

    /// Everything the details need for another subject.
    fn after_selection(&mut self) -> Task<Message> {
        self.name = None;
        self.tag.clear();
        self.editing = None;
        self.version = None;
        let subject = self.subject();
        let same = |known: Option<ObjectId>| known == subject.as_ref().map(|info| info.id);
        if !same(self.preview.as_ref().map(|known| known.0)) {
            self.preview = None;
        }
        if !same(self.versions.as_ref().map(|known| known.0)) {
            self.versions = None;
        }
        self.load_details()
    }

    fn load_details(&self) -> Task<Message> {
        let Some(subject) = self.subject().filter(|_| self.panel) else {
            return self.load_lines();
        };
        let mut task = self.load_lines();
        if self.preview.is_none() {
            task = task.and(self.load_preview(&subject));
        }
        if self.tab == Tab::Versions && self.versions.is_none() {
            task = task.and(self.load_versions(&subject));
        }
        task
    }

    async fn open_object(
        link: &Link<ObjectStore>,
        id: ObjectId,
    ) -> Result<data_object::Client, Problem> {
        let access = Access {
            read: true,
            write: false,
            delegate: false,
        };
        let store = link.client().await;
        let store = store.ok_or(Problem::Store(CallError::Disconnected))?;
        Ok(store.open(id, access, "object-space").await?.into_client())
    }

    async fn show(
        store: Link<ObjectStore>,
        decoders: Decoders,
        info: Rc<ObjectInfo>,
        version: Option<VersionId>,
    ) -> Preview {
        let read = async {
            let object = Self::open_object(&store, info.id).await?;
            Ok(if info.kind.starts_with("text/") {
                let text = match version {
                    Some(_) => content::text(&object, version, MAX_TEXT).await?,
                    None => content::beginning(&object, PREVIEW_FROM).await?,
                };
                let buffer = TextBuffer::new(&text);
                // A preview shows what links say.
                buffer.edit(|d| d.set_atoms(Rc::new(links::atoms)));
                Preview::Text(buffer)
            } else if info.kind.starts_with("image/") {
                let limit = Some(Size {
                    width: 640,
                    height: 400,
                });
                Preview::Picture(content::decode(&decoders, &object, version, limit).await?)
            } else {
                Preview::Nothing
            })
        };
        read.await.unwrap_or_else(Preview::Problem)
    }

    fn load_preview(&self, info: &Rc<ObjectInfo>) -> Task<Message> {
        if is_container(&info.kind) {
            return Task::cancel("preview");
        }
        let id = info.id;
        let show = Self::show(
            self.store.clone(),
            self.decoders.clone(),
            info.clone(),
            None,
        );
        let load = async move {
            // Whoever walks through a list does not want all of them.
            sleep(Duration::from_millis(40)).await;
            show.await
        };
        Task::perform(load, move |preview| Message::Preview(id, Rc::new(preview))).keyed("preview")
    }

    fn load_versions(&self, info: &Rc<ObjectInfo>) -> Task<Message> {
        let (link, info) = (self.store.clone(), info.clone());
        let id = info.id;
        let load = async move {
            let object = Self::open_object(&link, info.id).await.ok()?;
            Versions::load(&object, &info).await.ok()
        };
        Task::perform(load, move |versions| {
            Message::Versions(id, Rc::new(versions.unwrap_or_default()))
        })
        .keyed("versions")
    }

    fn library_changed(&mut self, library: Rc<Library>, changed: Changed) -> Task<Message> {
        let first = self.library.is_none();
        self.library = Some(library.clone());
        match &changed {
            None => self.relations.clear(),
            Some(changed) => self.relations.retain(|id, _| !changed.contains(id)),
        }
        let concerns = |id: &ObjectId| changed.as_ref().is_none_or(|changed| changed.contains(id));
        if let Some((id, places)) = &self.placing
            && library
                .get(id)
                .is_none_or(|info| Places::of(info) == *places)
        {
            self.placing = None;
        }
        // A collection that is gone cannot stay open.
        if let Place::In(id) = self.place
            && library.get(&id).is_none_or(|info| info.recovery)
        {
            self.past.retain(|place| *place != Place::In(id));
            let back = self.past.pop().unwrap_or(Place::All);
            return self.enter(back);
        }
        let subject = self.subject().map(|info| info.id);
        self.arrange_rows();
        if self.center.is_some_and(|id| library.get(&id).is_none()) {
            self.center = None;
        }
        if let Some(id) = self.expected.take_if(|id| library.get(id).is_some()) {
            self.select_ids(&[id]);
        }
        let mut task = Task::none();
        if first {
            task = Task::focus("center");
        }
        if self.subject().map(|info| info.id) != subject || first {
            task = task.and(self.after_selection());
        } else if let Some(id) = subject.filter(|id| concerns(id)) {
            // The old preview stays until the new one is there.
            if let Some(info) = library.get(&id) {
                task = task.and(self.load_preview(info));
                if self.tab == Tab::Versions {
                    task = task.and(self.load_versions(info));
                } else {
                    self.versions = None;
                }
            }
        }
        if self.is_searching() {
            task = task.and(Task::after(SEARCH_PAUSE, Message::SearchNow).keyed("search"));
        }
        if let Some(Question::Picker(_)) = &self.question {
            self.pick();
        }
        if self.place == Place::Tasks {
            task = task.and(self.read_tasks());
        }
        task.and(self.load_lines())
    }

    // ---- searching ----------------------------------------------------------

    /// The keyboard goes on to what is shown, with the first one selected.
    fn enter_results(&mut self) -> Task<Message> {
        if self.shown().is_empty() {
            return Task::none();
        }
        if self.selection.is_empty() {
            self.selection = Selection::single(0);
        }
        Task::focus("center").and(self.after_selection())
    }

    fn search(&self) -> Task<Message> {
        if !self.is_searching() {
            return Task::cancel("search");
        }
        let query = self.query.trim().to_string();
        let collection = match self.place {
            Place::In(id) if self.here => Some(id),
            _ => None,
        };
        let (link, place) = (self.store.clone(), self.place);
        Task::run(move |sender| async move {
            let request = Query {
                text: query.clone(),
                collection,
                include_recovery: place == Place::Recovery,
                limit: MOST_FOUND,
                ..Query::default()
            };
            let answer = link.call(|store| {
                let request = request.clone();
                async move { store.query(&request).await }
            });
            let Ok(objects) = answer.await else { return };
            let fits = |info: &ObjectInfo| match place {
                Place::Recovery => info.recovery,
                Place::Kind(kind @ crate::place::Kind::Internal) => kind.has(&info.kind),
                _ => !crate::library::is_internal(&info.kind),
            };
            let objects = objects.into_iter().filter(fits).map(Rc::new).collect();
            let mut found = Found {
                query,
                objects,
                excerpts: BTreeMap::new(),
            };
            sender.send(Message::Found(Rc::new(found.clone())));
            let wanted = Wanted::new(&found.query);
            let texts: Vec<ObjectId> = found
                .objects
                .iter()
                .filter(|info| info.kind.starts_with("text/"))
                .map(|info| info.id)
                .take(EXCERPTS)
                .collect();
            for id in texts {
                let Ok(object) = Self::open_object(&link, id).await else {
                    continue;
                };
                if let Ok(text) = content::beginning(&object, EXCERPT_FROM).await
                    && let Some(excerpt) = wanted.excerpt(&text, 110)
                {
                    found.excerpts.insert(id, excerpt);
                }
            }
            sender.send(Message::Excerpts(Rc::new(found)));
        })
        .keyed("search")
    }

    // ---- changing -----------------------------------------------------------

    fn run(&self, call: Call, after: After) -> Task<Message> {
        let (link, locale) = (self.actions.clone(), Locale::new(self.language));
        let work = async move { act::call(&link, call, locale).await };
        Task::perform(work, |done| Message::Done(Rc::new(done), after))
    }

    fn done(&mut self, done: &Done, after: After, cx: &Cx) -> Task<Message> {
        let t = Texts::new(cx.locale);
        match done {
            Done::Failed(problem) => Task::toast(Toast::problem(problem.as_str())),
            Done::Refused => Task::none(),
            Done::Outcome {
                summary,
                undo,
                made,
                found,
                quiet,
            } => {
                if let Some(undo) = undo {
                    self.undo.push(*undo);
                }
                let mut task = Task::none();
                if let Some(id) = made {
                    self.expected = Some(*id);
                    self.select_ids(&[*id]);
                }
                match (made, after.clone()) {
                    (Some(id), After::Open) => {
                        let call = Call::new("object.open", [objects(&[*id])]);
                        task = self.run(call, After::Nothing);
                    }
                    (Some(id), After::Gather(context)) => {
                        let open = Call::new("object.open", [objects(&[*id])]);
                        let open = self.run(open, After::Nothing);
                        task = self.gather(context, Vec::from([*id]), true, "").and(open);
                    }
                    (Some(id), After::Select) => task = Task::message(Message::Choose(*id)),
                    (_, After::Into(context)) if !found.is_empty() => {
                        task = self.gather(context, found.clone(), true, "");
                    }
                    _ => {}
                }
                if *quiet || summary.is_empty() {
                    return task;
                }
                let mut toast = Toast::new(summary.as_str());
                match (undo, found.first()) {
                    (Some(undo), _) => toast = toast.action(t.undo(), Message::UndoThis(*undo)),
                    // Nothing new: the object that has the content.
                    (None, Some(id)) if after == After::Offer => {
                        toast = toast.action(t.show(), Message::Choose(*id));
                    }
                    _ => {}
                }
                task.and(Task::toast(toast))
            }
        }
    }

    /// Puts objects into a collection or context, or takes them out.
    fn gather(
        &self,
        container: ObjectId,
        ids: Vec<ObjectId>,
        put: bool,
        summary: &str,
    ) -> Task<Message> {
        let info = self.library.as_ref().and_then(|l| l.get(&container));
        if info.is_some_and(|info| info.kind == COLLECTION) {
            let action = if put {
                "collection.add"
            } else {
                "collection.remove"
            };
            let into = property("collection", Value::Object(container));
            return self.run(Call::new(action, [objects(&ids), into]), After::Nothing);
        }
        let (link, summary) = (self.store.clone(), summary.to_string());
        let locale = Locale::new(self.language);
        let work = async move { act::gather(&link, container, ids, put, summary, locale).await };
        Task::perform(work, |done| Message::Done(Rc::new(done), After::Nothing))
    }

    /// Something was dropped on, or chosen for, a collection.
    fn put(&mut self, container: ObjectId, ids: Vec<ObjectId>, cx: &Cx) -> Task<Message> {
        let t = Texts::new(cx.locale);
        let Some(library) = self.library.clone() else {
            return Task::none();
        };
        let Some(target) = library.get(&container) else {
            return Task::none();
        };
        let members = library.members(&container);
        // Nothing twice, and no collection into itself.
        let new: Vec<ObjectId> = ids
            .iter()
            .copied()
            .filter(|id| !members.contains(id) && !library.lies_in(&container, id))
            .collect();
        if new.is_empty() {
            let known = ids.iter().all(|id| members.contains(id));
            let sentence = if known {
                t.gathered_known(&target.name)
            } else {
                t.gathered_circle(&target.name)
            };
            return Task::toast(Toast::new(sentence).icon("info"));
        }
        let summary = t.gathered_done(new.len() as i64, &target.name);
        self.gather(container, new, true, &summary)
    }

    fn drop_on(&mut self, target: u64, cx: &Cx) -> Task<Message> {
        if self.place == Place::Exchange && !self.is_searching() {
            return self.import_onto(target);
        }
        let ids = self.selected_ids();
        if ids.is_empty() {
            return Task::none();
        }
        if target == RECOVERY_TARGET {
            return self.update(Message::Discard, cx);
        }
        if target == EXPORT_TARGET {
            let call = Call::new("exchange.export", [objects(&ids)]);
            return self.run(call, After::Nothing);
        }
        let library = self.library.clone().unwrap_or_default();
        let found = library.members.keys().find(|id| key(id) == target);
        match found {
            Some(container) => self.put(*container, ids, cx),
            None => Task::none(),
        }
    }

    /// Tiles were dragged to other places, onto a collection, or out of the
    /// field.
    fn moved(&mut self, tiles: Vec<(u64, i32, i32)>, cx: &Cx) -> Task<Message> {
        if let Some(target) = self.drag.target() {
            return self.drop_on(target, cx);
        }
        let rows = self.rows.clone();
        let width = view::center_width(self, cx);
        let shown = rows.iter().take(view::MOST_TILES);
        let ids: Vec<ObjectId> = shown.map(|info| info.id).collect();
        let (collection, places) = match self.place {
            Place::In(id) => {
                let info = self.library.as_ref().and_then(|l| l.get(&id)).cloned();
                let places = info.as_ref().map(|info| self.places(info));
                (Some(id), places.unwrap_or_default())
            }
            _ => (None, Places::default()),
        };
        let now = places.arranged(&ids, &view::links(self, &ids), width);
        // The middle of the tile below the pointer decides.
        if let Some((moved, x, y)) = tiles.first() {
            let middle = (x + TILE.0 / 2, y + TILE.1 / 2);
            let below = rows.iter().zip(&now).find(|(info, (left, top))| {
                let is_moved = tiles.iter().any(|(id, ..)| *id == key(&info.id));
                let inside = (*left..left + TILE.0).contains(&middle.0)
                    && (*top..top + TILE.1).contains(&middle.1);
                inside && !is_moved && is_container(&info.kind) && key(&info.id) != *moved
            });
            if let Some((container, _)) = below {
                return self.put(container.id, self.selected_ids(), cx);
            }
        }
        let Some(collection) = collection else {
            let t = Texts::new(cx.locale);
            return Task::toast(Toast::new(t.arrange_automatic()).icon("info"));
        };
        // From now on the others stay where they are, too.
        let mut new = places;
        for (id, place) in ids.iter().zip(now) {
            if new.get(id).is_none() {
                new.set(*id, place);
            }
        }
        for (tile, x, y) in tiles {
            if let Some(id) = ids.iter().find(|id| key(id) == tile) {
                new.set(*id, (x, y));
            }
        }
        new.keep(ids);
        let property = new.property();
        self.placing = Some((collection, new));
        let (link, locale) = (self.store.clone(), cx.locale);
        let work = async move { act::arrange(&link, collection, property, locale).await };
        Task::perform(work, |done| Message::Done(Rc::new(done), After::Nothing))
    }

    // ---- questions ----------------------------------------------------------

    /// An action from a menu: runs it, or asks what is missing.
    fn act(&mut self, action: &ActionDescriptor) -> Task<Message> {
        self.branching = None;
        let ids = self.selected_ids();
        let ids = match (ids.is_empty(), self.subject()) {
            (true, Some(subject)) => Vec::from([subject.id]),
            _ => ids,
        };
        match action.id.as_str() {
            "object.open" => {
                return match ids.as_slice() {
                    [id] => self.open(*id),
                    _ => Task::none(),
                };
            }
            "object.rename" => return self.rename(),
            "collection.add" => return self.ask(Purpose::Gather(ids)),
            "object.relate" => {
                return match ids.as_slice() {
                    [id] => self.ask(Purpose::Relate(*id)),
                    _ => Task::none(),
                };
            }
            _ => {}
        }
        // Versions are chosen in the timeline, not typed.
        let mut action = action.clone();
        action
            .parameters
            .retain(|parameter| parameter.required || parameter.r#type != ValueType::Bytes);
        let action = &action;
        let library = self.library.clone().unwrap_or_default();
        let first = ids.first().and_then(|id| library.get(id));
        let prompt = ActionPrompt::new(action, first.map(|info| &**info));
        if prompt.has_questions() {
            let wanted: Vec<(usize, Vec<String>)> = prompt
                .wanted_objects()
                .map(|(index, kinds)| (index, kinds.to_vec()))
                .collect();
            self.question = Some(Question::Prompt(prompt));
            let offer = wanted.into_iter().map(|(index, kinds)| {
                let fits = |info: &&Rc<ObjectInfo>| {
                    !info.recovery && values::kind_accepted(&kinds, &info.kind)
                };
                let mut found: Vec<Rc<ObjectInfo>> =
                    library.objects.values().filter(fits).cloned().collect();
                order(&mut found, (Column::Modified, false));
                let found = found.iter().take(PICKED).map(|info| (**info).clone());
                Task::message(Message::PromptObjects(index, Rc::new(found.collect())))
            });
            return Task::batch(offer);
        }
        self.run(Call::new(&action.id, [objects(&ids)]), After::Nothing)
    }

    fn ask(&mut self, purpose: Purpose) -> Task<Message> {
        self.question = Some(Question::Picker(Picker {
            purpose,
            query: String::new(),
            found: Rc::default(),
            chosen: None,
            kind: String::new(),
        }));
        self.pick();
        Task::none()
    }

    /// Fills the picker with what fits.
    fn pick(&mut self) {
        let library = self.library.clone().unwrap_or_default();
        let Some(Question::Picker(picker)) = &mut self.question else {
            return;
        };
        let before = picker
            .chosen
            .and_then(|index| picker.found.get(index))
            .map(|info| info.id);
        let wanted = Wanted::new(&picker.query);
        let fits = |info: &&Rc<ObjectInfo>| {
            let kind = match &picker.purpose {
                Purpose::Gather(ids) => {
                    is_container(&info.kind)
                        && ids.iter().all(|id| !library.lies_in(&info.id, id))
                        && ids.iter().any(|id| !library.members(&info.id).contains(id))
                }
                Purpose::Relate(id) => {
                    info.id != *id
                        && !crate::library::is_internal(&info.kind)
                        && info.kind != CONTEXT
                }
            };
            kind && !info.recovery && (wanted.is_empty() || !wanted.places(&info.name).is_empty())
        };
        let mut found: Vec<Rc<ObjectInfo>> =
            library.objects.values().filter(fits).cloned().collect();
        order(&mut found, (Column::Modified, false));
        found.truncate(PICKED);
        picker.chosen = before
            .and_then(|id| found.iter().position(|info| info.id == id))
            .or((!found.is_empty() && !wanted.is_empty()).then_some(0));
        picker.found = Rc::new(found);
    }

    fn picked(&mut self, cx: &Cx) -> Task<Message> {
        let Some(Question::Picker(picker)) = self.question.take() else {
            return Task::none();
        };
        let chosen = picker.chosen.and_then(|index| picker.found.get(index));
        match picker.purpose {
            Purpose::Gather(ids) => match chosen {
                Some(container) => self.put(container.id, ids, cx),
                None => {
                    // A name nobody has: a new collection for them.
                    let name = picker.query.trim();
                    if name.is_empty() {
                        return Task::none();
                    }
                    let (link, name) = (self.actions.clone(), name.to_string());
                    let locale = cx.locale;
                    let work = async move {
                        let create = Call::new("collection.create", [text("name", &name)]);
                        match act::call(&link, create, locale).await {
                            Done::Outcome { made: Some(id), .. } => {
                                let into = property("collection", Value::Object(id));
                                let add = Call::new("collection.add", [objects(&ids), into]);
                                act::call(&link, add, locale).await
                            }
                            other => other,
                        }
                    };
                    Task::perform(work, |done| Message::Done(Rc::new(done), After::Nothing))
                }
            },
            Purpose::Relate(id) => {
                let Some(target) = chosen else {
                    return Task::none();
                };
                let mut arguments =
                    Vec::from([objects(&[id]), property("target", Value::Object(target.id))]);
                if !picker.kind.trim().is_empty() {
                    arguments.push(text("relation", picker.kind.trim()));
                }
                self.run(Call::new("object.relate", arguments), After::Nothing)
            }
        }
    }

    fn rename(&mut self) -> Task<Message> {
        let Some(subject) = self.subject() else {
            return Task::none();
        };
        self.panel = true;
        self.tab = Tab::Overview;
        self.name = Some(subject.name.clone());
        self.load_details().and(Task::focus("name"))
    }

    /// Stores what is being edited. The value keeps its type.
    fn edited(&mut self, cx: &Cx) -> Task<Message> {
        let (Some(editing), Some(subject)) = (self.editing.take(), self.subject()) else {
            return Task::none();
        };
        let known = subject.properties.iter().find(|p| p.name == editing.name);
        let wanted = known.map_or(ValueType::Text, |known| values::type_of(&known.value));
        let value = match editing.text.trim().is_empty() {
            true => Some(Value::None),
            false => values::parse(&editing.text, wanted, cx.now, cx.locale),
        };
        let Some(value) = value else {
            self.editing = Some(Editing {
                problem: true,
                ..editing
            });
            return Task::none();
        };
        if known.map(|known| &known.value) == Some(&value) {
            return Task::none();
        }
        let arguments = [
            objects(&[subject.id]),
            text("property", &editing.name),
            property("value", value),
        ];
        self.run(Call::new("object.set_property", arguments), After::Nothing)
    }

    fn react(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        match message {
            Message::Connections => {}
            Message::Library(library, changed) => return self.library_changed(library, changed),
            Message::Medium(medium) => {
                self.medium = (medium.place != Medial::Disk).then_some(medium);
            }
            Message::Actions(list) => self.descriptors = list,
            Message::Start(id) => {
                self.place = Place::In(id);
                return self.enter(Place::In(id));
            }

            Message::Go(place) => return self.go(place),
            Message::TasksRead => {
                if let Some(library) = self.library.clone() {
                    self.tasks.arrange(&library);
                    self.tasks.read = true;
                }
            }
            Message::TaskScope(only) => {
                self.tasks.only_context = only;
                if let Some(library) = self.library.clone() {
                    self.tasks.arrange(&library);
                }
            }
            Message::SelectTask(selection) => self.tasks.selection = selection,
            Message::TickTask(row) => {
                if let Some((note, task)) = self.tasks.task(row) {
                    let arguments = [
                        property("note", Value::Object(note)),
                        property("line", Value::Int(task.line.into())),
                        text("text", &task.text),
                    ];
                    return self.run(Call::new("task.tick", arguments), After::Nothing);
                }
            }
            Message::OpenTask(row) => {
                if let Some((note, line)) = self.tasks.target(row) {
                    let arguments = [
                        property("note", Value::Object(note)),
                        property("line", Value::Int(line.into())),
                    ];
                    return self.run(Call::new("task.open", arguments), After::Nothing);
                }
            }
            Message::Folder(listing) => {
                if self.place == Place::Exchange {
                    self.outside.show((*listing).clone());
                    return Task::after(exchange::AGAIN, Message::ReadFolder).keyed("folder");
                }
            }
            Message::ReadFolder => {
                if self.place == Place::Exchange {
                    return self.read_folder();
                }
            }
            Message::SelectFiles(selection) => self.outside.selection = selection,
            Message::PressFile(index, modifiers) => {
                self.outside.selection = pressed(&self.outside.selection, index, modifiers);
            }
            Message::Import => {
                let files = self.outside.importable();
                let paths = files.into_iter().map(|file| file.path.clone()).collect();
                return self.import(paths);
            }
            Message::ImportFile(index) => {
                let file = self.outside.files().get(index);
                return self.import(file.map(|file| file.path.clone()).into_iter().collect());
            }
            Message::Back => {
                if self.is_searching() {
                    return self.update(Message::LeaveSearch, cx);
                }
                if let Some(place) = self.past.pop() {
                    self.future.push(self.place);
                    return self.enter(place);
                }
            }
            Message::Forward => {
                if let Some(place) = self.future.pop() {
                    self.past.push(self.place);
                    return self.enter(place);
                }
            }
            Message::Look(look) => {
                if self.is_searching() {
                    let left = self.update(Message::LeaveSearch, cx);
                    return left.and(self.update(Message::Look(look), cx));
                }
                if look == Look::Graph {
                    let selected = self.selected_ids();
                    let own = match self.place {
                        Place::In(id) => Some(id),
                        _ => self.rows.first().map(|info| info.id),
                    };
                    self.center = selected.first().copied().or(own);
                    self.selection = Selection::none();
                }
                self.looks.insert(self.place, look);
                self.arrange_rows();
                return self.after_selection();
            }
            Message::Sort(column, ascending) => {
                self.sort = (COLUMNS[column.min(COLUMNS.len() - 1)], ascending);
                self.arrange_rows();
            }
            Message::Panel(shown) => {
                self.panel = shown;
                return self.load_details();
            }

            Message::Select(selection) => {
                self.selection = selection;
                return self.after_selection();
            }
            Message::Tiles(tiles) => {
                let ids: Vec<ObjectId> = {
                    let shown = self.shown();
                    let chosen = shown.iter().filter(|info| tiles.contains(&key(&info.id)));
                    chosen.map(|info| info.id).collect()
                };
                self.select_ids(&ids);
                return self.after_selection();
            }
            Message::Press(index, modifiers) => {
                let selection = pressed(&self.selection, index, modifiers);
                return self.react(Message::Select(selection), cx);
            }
            Message::Click(index) if self.place == Place::Exchange && !self.is_searching() => {
                if self.outside.selection.len() > 1 {
                    self.outside.selection = Selection::single(index);
                }
            }
            Message::Click(index) => {
                if self.selection.len() > 1 {
                    return self.react(Message::Select(Selection::single(index)), cx);
                }
            }
            Message::SelectAll if self.place == Place::Exchange && !self.is_searching() => {
                self.outside.selection = Selection::all(self.outside.files().len());
            }
            Message::SelectAll => {
                let all = Selection::all(self.shown().len());
                return self.react(Message::Select(all), cx);
            }
            Message::Choose(id) => {
                let library = self.library.clone().unwrap_or_default();
                let mut task = Task::none();
                if self.shown().iter().all(|info| info.id != id)
                    && let Some(info) = library.get(&id)
                {
                    // Not here: goes where it is.
                    let place = match library.parents(&id).first() {
                        _ if info.recovery => Place::Recovery,
                        Some(parent) => Place::In(parent.id),
                        None => Place::All,
                    };
                    task = self.go(place);
                }
                self.select_ids(&[id]);
                return task.and(self.after_selection());
            }
            Message::Open(id) => return self.open(id),
            Message::OpenIndex(index) => {
                let id = self.shown().get(index).map(|info| info.id);
                return id.map_or(Task::none(), |id| self.open(id));
            }
            Message::Moved(tiles) => return self.moved(tiles, cx),
            Message::Dropped(target) => return self.drop_on(target, cx),
            Message::Center(id) => {
                self.center = Some(id);
                self.selection = Selection::none();
                return self.after_selection();
            }

            Message::ShowGraph(id) => {
                self.looks.insert(self.place, Look::Graph);
                self.query.clear();
                self.found = None;
                self.arrange_rows();
                return self.react(Message::Center(id), cx);
            }

            Message::Find => return Task::focus("search"),
            Message::Results => {
                let query = self.query.trim();
                if self.is_searching() && self.found.as_ref().is_none_or(|f| f.query != query) {
                    self.to_results = true;
                    return self.search();
                }
                return self.enter_results();
            }
            Message::Search(query) => {
                let began = !self.is_searching();
                self.to_results = false;
                self.query = query;
                if !self.is_searching() {
                    return self.react(Message::LeaveSearch, cx);
                }
                if began {
                    self.selection = Selection::none();
                }
                return Task::after(SEARCH_PAUSE, Message::SearchNow).keyed("search");
            }
            Message::SearchNow => return self.search(),
            Message::Scope(here) => {
                self.here = here;
                return self.search();
            }
            Message::Found(found) => {
                if self.is_searching() {
                    let selected = self.selected_ids();
                    // Excerpts of the search before stay until there are new ones.
                    let mut found = (*found).clone();
                    if let Some(before) = &self.found {
                        found.excerpts = before.excerpts.clone();
                    }
                    self.found = Some(Rc::new(found));
                    self.select_ids(&selected);
                    if core::mem::take(&mut self.to_results) {
                        return self.enter_results();
                    }
                    return self.after_selection();
                }
            }
            Message::Excerpts(found) => {
                if self.is_searching() {
                    self.found = Some(found);
                }
            }
            Message::LeaveSearch => {
                let selected = self.selected_ids();
                self.query.clear();
                self.found = None;
                self.here = false;
                self.select_ids(&selected);
                return Task::cancel("search").and(self.after_selection());
            }

            Message::NewNote => {
                let library = self.library.clone().unwrap_or_default();
                let mut arguments = Vec::new();
                let mut after = After::Open;
                if let Place::In(id) = self.place {
                    match library.get(&id).map(|info| info.kind.as_str()) {
                        Some(COLLECTION) => {
                            arguments.push(property("collection", Value::Object(id)));
                        }
                        Some(CONTEXT) => after = After::Gather(id),
                        _ => {}
                    }
                }
                return self.run(Call::new("object.create_note", arguments), after);
            }
            Message::NewCollection => {
                let create = self
                    .descriptors
                    .iter()
                    .find(|a| a.id == "collection.create");
                if let Some(create) = create {
                    self.question = Some(Question::Prompt(ActionPrompt::new(create, None)));
                }
            }
            Message::Act(action) => return self.act(&action),
            Message::Do(call) => return self.run(call, After::Nothing),
            Message::Done(done, after) => return self.done(&done, after, cx),
            Message::Undo => {
                let t = Texts::new(cx.locale);
                return match self.undo.last().copied() {
                    Some(undo) => self.react(Message::UndoThis(undo), cx),
                    None => Task::toast(Toast::new(t.undone_nothing()).icon("info")),
                };
            }
            Message::UndoThis(undo) => {
                self.undo.retain(|known| *known != undo);
                let (actions, store) = (self.actions.clone(), self.store.clone());
                let locale = cx.locale;
                let work = async move { act::take_back(&actions, &store, undo, locale).await };
                return Task::perform(work, move |result| Message::Undone(undo, result));
            }
            Message::Undone(_, Ok(sentence)) => {
                let t = Texts::new(cx.locale);
                let sentence = match sentence.is_empty() {
                    true => t.undone_done().into(),
                    false => sentence,
                };
                let toast = Toast::new(sentence).icon("undo");
                return Task::toast(toast.duration(Duration::from_secs(4)));
            }
            Message::Undone(_, Err(problem)) => return Task::toast(Toast::problem(problem)),
            Message::Discard => {
                let present = self.selected();
                let present = present.iter().filter(|info| !info.recovery);
                let ids: Vec<ObjectId> = present.map(|info| info.id).collect();
                if !ids.is_empty() {
                    let call = Call::new("object.discard", [objects(&ids)]);
                    return self.run(call, After::Nothing);
                }
                // In Recovery the same key means what comes after it.
                let ids = self.selected_ids();
                if !ids.is_empty() {
                    return self.react(Message::AskErase(ids), cx);
                }
            }
            Message::AskErase(ids) => {
                let call = Call::new(act::ERASE, [objects(&ids)]);
                return self.run(call, After::Nothing);
            }
            Message::Prompt(input) => {
                if let Some(Question::Prompt(prompt)) = &mut self.question {
                    prompt.input(input);
                }
            }
            Message::PromptObjects(index, objects) => {
                if let Some(Question::Prompt(prompt)) = &mut self.question {
                    prompt.set_objects(index, (*objects).clone());
                }
            }
            Message::PromptRun => {
                let Some(Question::Prompt(prompt)) = &self.question else {
                    return Task::none();
                };
                let Some(mut arguments) = prompt.arguments(cx) else {
                    return Task::none();
                };
                let action = prompt.action.id.clone();
                let ids = self.selected_ids();
                // The prompt knows only the first of several.
                let many = |name: &str| {
                    let mut all = prompt.action.parameters.iter();
                    all.any(|parameter| parameter.name == name && parameter.many)
                };
                if ids.len() > 1 && many("object") {
                    arguments.retain(|argument| argument.name != "object");
                    arguments.push(objects(&ids));
                }
                self.question = None;
                if let Some(version) = self.branching.take().filter(|_| action == "object.branch") {
                    let bytes = Value::Bytes(version.hash.bytes.to_vec());
                    arguments.push(property("version", bytes));
                }
                let after = match action.as_str() {
                    "collection.create" | "object.duplicate" => After::Select,
                    _ => After::Nothing,
                };
                return self.run(Call::new(&action, arguments), after);
            }
            Message::Pick(purpose) => return self.ask(purpose),
            Message::PickQuery(query) => {
                if let Some(Question::Picker(picker)) = &mut self.question {
                    picker.query = query;
                    picker.chosen = None;
                }
                self.pick();
            }
            Message::PickSelect(index) => {
                if let Some(Question::Picker(picker)) = &mut self.question {
                    picker.chosen = Some(index);
                }
            }
            Message::PickKind(kind) => {
                if let Some(Question::Picker(picker)) = &mut self.question {
                    picker.kind = kind;
                }
            }
            Message::PickRun => return self.picked(cx),
            Message::CloseQuestion => {
                self.question = None;
                self.branching = None;
            }

            Message::Tab(tab) => {
                self.tab = tab;
                self.version = None;
                return self.load_details();
            }
            Message::Preview(id, preview) => {
                if self.subject().is_some_and(|info| info.id == id) {
                    self.preview = Some((id, preview));
                }
            }
            Message::Versions(id, versions) => {
                if self.subject().is_some_and(|info| info.id == id) {
                    let gone = |key: &u64| versions.by_key(*key).is_none();
                    if self.version.as_ref().is_some_and(|(key, _)| gone(key)) {
                        self.version = None;
                    }
                    self.versions = Some((id, versions));
                }
            }
            Message::Version(chosen) => {
                let (Some(subject), Some((_, versions))) = (self.subject(), &self.versions) else {
                    return Task::none();
                };
                let Some(version) = versions.by_key(chosen) else {
                    return Task::none();
                };
                if version.info.id == versions.head {
                    self.version = None;
                    return Task::none();
                }
                let version = version.info.id;
                let before = self.version.take().and_then(|(_, preview)| preview);
                self.version = Some((chosen, before));
                let show = Self::show(
                    self.store.clone(),
                    self.decoders.clone(),
                    subject,
                    Some(version),
                );
                return Task::perform(show, move |preview| {
                    Message::VersionText(chosen, Rc::new(preview))
                })
                .keyed("version");
            }
            Message::StartBranch(version) => {
                let action = self.descriptors.iter().find(|a| a.id == "object.branch");
                let (Some(action), Some(subject)) = (action, self.subject()) else {
                    return Task::none();
                };
                // Only the name is asked for; the version is known.
                let mut action = action.clone();
                action
                    .parameters
                    .retain(|parameter| parameter.name != "version");
                self.question = Some(Question::Prompt(ActionPrompt::new(&action, Some(&subject))));
                self.branching = Some(version);
            }
            Message::VersionText(chosen, preview) => {
                if let Some((known, shown)) = &mut self.version
                    && *known == chosen
                {
                    *shown = Some(preview);
                }
            }
            Message::Relations(found) => {
                self.relations.extend(found.iter().cloned());
            }
            Message::Remove(relation) => {
                let t = Texts::new(cx.locale);
                if relation.kind == CONTAINS {
                    let library = self.library.clone().unwrap_or_default();
                    let name = library.get(&relation.source);
                    let name = name.map_or("", |info| info.name.as_str());
                    let summary = t.gathered_removed(name);
                    let ids = Vec::from([relation.target]);
                    return self.gather(relation.source, ids, false, &summary);
                }
                let arguments = [
                    objects(&[relation.source]),
                    property("target", Value::Object(relation.target)),
                    text("relation", &relation.kind),
                ];
                return self.run(Call::new("object.unrelate", arguments), After::Nothing);
            }

            Message::Rename => return self.rename(),
            Message::Name(name) => self.name = Some(name),
            Message::NameDone => {
                let (Some(name), Some(subject)) = (self.name.take(), self.subject()) else {
                    return Task::none();
                };
                let name = name.trim();
                if name.is_empty() || name == subject.name {
                    return Task::focus("center");
                }
                let arguments = [objects(&[subject.id]), text("name", name)];
                let rename = self.run(Call::new("object.rename", arguments), After::Nothing);
                return rename.and(Task::focus("center"));
            }
            Message::NewTag(tag) => self.tag = tag,
            Message::TagDone => {
                let tag = core::mem::take(&mut self.tag);
                if let Some(subject) = self.subject().filter(|_| !tag.trim().is_empty()) {
                    let arguments = [objects(&[subject.id]), text("tag", tag.trim())];
                    return self.run(Call::new("object.tag", arguments), After::Nothing);
                }
            }
            Message::Edit(name) => {
                let subject = self.subject();
                let known = subject.as_ref().and_then(|subject| {
                    let found = subject.properties.iter().find(|p| p.name == name);
                    found.map(|found| values::show(&found.value, cx.locale))
                });
                self.editing = Some(Editing {
                    name,
                    text: known.unwrap_or_default(),
                    problem: false,
                });
                return Task::focus("property");
            }
            Message::EditText(new) => {
                if let Some(editing) = &mut self.editing {
                    editing.text = new;
                    editing.problem = false;
                }
            }
            Message::EditDone => return self.edited(cx),
            Message::EditCancel => {
                self.editing = None;
                self.name = None;
            }
        }
        Task::none()
    }

    /// Texts of results and errors come from the services.
    fn follow_actions(&self, locale: Locale) -> Task<Message> {
        follow_actions(&self.actions, locale, Message::Actions).keyed("actions")
    }
}

/// Every object once, in the same order.
/// The selection after the button went down on a row that can be dragged.
fn pressed(before: &Selection, index: usize, modifiers: Modifiers) -> Selection {
    let mut selection = before.clone();
    if modifiers.shift {
        selection.extend_to(index);
    } else if modifiers.control {
        selection.toggle(index);
    } else if selection.contains(index) {
        // Several may be dragged.
        selection.set_caret(index);
    } else {
        selection = Selection::single(index);
    }
    selection
}

pub(crate) fn unique(ids: impl IntoIterator<Item = ObjectId>) -> Vec<ObjectId> {
    let mut seen = BTreeSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

impl App for ObjectSpace {
    type Message = Message;

    fn start(&mut self, cx: &Cx) -> Task<Message> {
        self.language = cx.locale.language;
        let mut task = self
            .connections
            .watch(Message::Connections)
            .and(self.follow_store())
            .and(self.follow_actions(cx.locale));
        if let Some(document) = self.document.clone() {
            let read = async move {
                let info = document.call(|object| async move { object.info().await });
                info.await.map(|info| info.id)
            };
            task = task.and(Task::perform(read, |result| match result {
                Ok(id) => Message::Start(id),
                Err(_) => Message::Connections,
            }));
        }
        task
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        view::view(self, cx)
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        let mut task = Task::none();
        if cx.locale.language != self.language {
            self.language = cx.locale.language;
            task = self.follow_actions(cx.locale);
        }
        task.and(self.react(message, cx))
    }

    fn title(&self, cx: &Cx) -> Option<String> {
        Some(view::place_name(self, self.place, cx.locale))
    }
}

/// Keeps the state of widgets apart for different objects.
pub(crate) fn subject_key(info: &ObjectInfo) -> u64 {
    key(&info.id)
}

/// The view behind a key or a part of the switch.
pub(crate) fn look_at(index: usize) -> Look {
    LOOKS[index.min(LOOKS.len() - 1)]
}

/// An error of the store as a sentence, for views.
pub(crate) fn explain(problem: &Problem, locale: Locale) -> String {
    match problem {
        Problem::Store(CallError::Service(StoreError::NotFound)) => {
            StoreError::NotFound.explain(locale)
        }
        problem => problem.explain(locale),
    }
}
