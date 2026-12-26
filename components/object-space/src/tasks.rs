//! The open tasks of all notes, grouped by their note. The lines are read into
//! an index; a tick is an action, as everywhere.

use alloc::rc::Rc;
use alloc::vec::Vec;

use synordel_action_kit::tasks::{Index, NOTE, Task};
use synordel_appkit::contracts::common::{ObjectId, Value};
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::ui::Selection;

use crate::library::{CONTEXT, Library};
use crate::place::compare_names;

/// A row of the list.
#[derive(Clone)]
pub enum Row {
    Note(Rc<ObjectInfo>),
    Task(ObjectId, Task),
}

#[derive(Default)]
pub struct Tasks {
    pub index: Rc<Index>,
    pub rows: Rc<Vec<Row>>,
    pub selection: Selection,
    /// The notes have been read once.
    pub read: bool,
    pub only_context: bool,
    /// The context the user works in.
    pub context: Option<Rc<ObjectInfo>>,
}

/// The notes whose tasks count.
pub fn notes(library: &Library) -> impl Iterator<Item = &ObjectInfo> + Clone {
    let all = library.objects.values().map(|info| &**info);
    all.filter(|info| info.kind == NOTE && !info.recovery)
}

fn current_context(library: &Library) -> Option<Rc<ObjectInfo>> {
    let active = |info: &ObjectInfo| {
        let property = info.properties.iter().find(|p| p.name == "active");
        match property.map(|p| &p.value) {
            Some(Value::Time(time)) => Some(*time),
            _ => None,
        }
    };
    let contexts = library.objects.values();
    let contexts = contexts.filter(|info| info.kind == CONTEXT && !info.recovery);
    let used = contexts.filter_map(|info| Some((active(info)?, info)));
    used.max_by_key(|(time, _)| *time)
        .map(|(_, info)| info.clone())
}

impl Tasks {
    /// The rows of what the index knows, keeping the keyboard at its task.
    pub fn arrange(&mut self, library: &Library) {
        let at = self.selection.caret();
        let before = at.and_then(|at| self.target(at));
        self.context = current_context(library);
        let context = self.context.as_ref().filter(|_| self.only_context);
        let mut groups: Vec<_> = library
            .objects
            .values()
            .filter(|info| info.kind == NOTE && !info.recovery)
            .filter(|info| context.is_none_or(|c| library.lies_in(&info.id, &c.id)))
            .filter_map(|info| Some((info, self.index.tasks(info.id)?)))
            .filter(|(_, tasks)| tasks.iter().any(|task| !task.done))
            .collect();
        groups.sort_by(|(a, _), (b, _)| compare_names(&a.name, &b.name).then(a.id.cmp(&b.id)));
        let mut rows = Vec::new();
        for (info, tasks) in groups {
            rows.push(Row::Note(info.clone()));
            let open = tasks.iter().filter(|task| !task.done);
            rows.extend(open.map(|task| Row::Task(info.id, task.clone())));
        }
        self.rows = Rc::new(rows);
        self.selection = match (before, at) {
            (Some(before), Some(at)) => {
                let same = (0..self.rows.len()).find(|row| self.target(*row) == Some(before));
                // Ticked: the next one takes its place.
                let at = same.unwrap_or(at.min(self.rows.len().saturating_sub(1)));
                match self.rows.is_empty() {
                    true => Selection::none(),
                    false => Selection::single(at),
                }
            }
            _ => Selection::none(),
        };
    }

    /// Number of open tasks shown.
    pub fn count(&self) -> usize {
        let tasks = self.rows.iter().filter(|row| matches!(row, Row::Task(..)));
        tasks.count()
    }

    pub fn task(&self, row: usize) -> Option<(ObjectId, Task)> {
        match self.rows.get(row)? {
            Row::Task(note, task) => Some((*note, task.clone())),
            Row::Note(_) => None,
        }
    }

    /// Note and line a row stands for.
    pub fn target(&self, row: usize) -> Option<(ObjectId, u32)> {
        match self.rows.get(row)? {
            Row::Task(note, task) => Some((*note, task.line)),
            Row::Note(info) => Some((info.id, 1)),
        }
    }
}
