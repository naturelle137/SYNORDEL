//! Tasks are lines of notes, written `- [ ] like this`. Here is the one reading
//! of them, the tick, and an index that is derived from the notes: nothing of
//! it is stored.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_contracts::common::{ObjectId, Value};
use synordel_contracts::draft::{self, DRAFT, Draft};
use synordel_contracts::link;
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectInfo, VersionId, data_object};

/// Kind of the objects that have tasks.
pub const NOTE: &str = "text/note";
/// Bytes of a note that are read; tasks behind them are not listed.
pub const MAX_NOTE: usize = 256 << 10;
/// Tasks of one note.
pub const MAX_OF_NOTE: usize = 500;
/// Characters of a task that are shown.
pub const MAX_SHOWN: usize = 160;

/// A line that is a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub done: bool,
    /// Byte of the sign between the brackets.
    pub sign: usize,
    /// Where the text begins.
    pub text: usize,
}

/// The task a line is, if it is one.
pub fn line_of(line: &str) -> Option<Line> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    let item = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))?;
    let done = match item.get(..3)? {
        "[ ]" => false,
        "[x]" | "[X]" => true,
        _ => return None,
    };
    // At the very end the space may be missing.
    let after = &item[3..];
    if !after.is_empty() && !after.starts_with(' ') {
        return None;
    }
    Some(Line {
        done,
        sign: indent + 3,
        text: indent + 6.min(rest.len()),
    })
}

/// A task of a note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// Number of its line, counted from 1.
    pub line: u32,
    pub done: bool,
    /// Shortened, see [`shown`].
    pub text: String,
}

/// The text of a task as lists show it and calls name it: links are their
/// names.
pub fn shown(text: &str) -> String {
    let text = link::plain(text);
    let text = text.trim();
    match text.char_indices().nth(MAX_SHOWN) {
        Some((end, _)) => {
            let mut out = String::from(text[..end].trim_end());
            out.push('…');
            out
        }
        None => text.into(),
    }
}

/// The tasks of a text in the order of its lines. A box without words is none.
pub fn of_text(text: &str) -> impl Iterator<Item = Task> + '_ {
    let lines = text.split('\n').enumerate();
    lines.filter_map(|(index, line)| {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let task = line_of(line)?;
        let words = shown(&line[task.text..]);
        (!words.is_empty()).then(|| Task {
            line: index as u32 + 1,
            done: task.done,
            text: words,
        })
    })
}

/// `text` with the task in this line ticked or not. `None` if the line is no
/// task.
pub fn set(text: &str, line: u32, done: bool) -> Option<String> {
    let number = usize::try_from(line).ok()?.checked_sub(1)?;
    let start: usize = match number {
        0 => 0,
        number => text.match_indices('\n').nth(number - 1)?.0 + 1,
    };
    let rest = &text[start..];
    let task = line_of(&rest[..rest.find('\n').unwrap_or(rest.len())])?;
    let at = start + task.sign;
    let sign = if done { "x" } else { " " };
    Some([&text[..at], sign, &text[at + 1..]].concat())
}

/// The line of the open (or, to open it again, done) task a call names: the one
/// in `line` if it still has these words, else the only one that has them.
/// `None` if the line has changed, so that nothing is ticked on a guess.
pub fn find(
    text: &str,
    line: Option<u32>,
    wanted: impl Fn(&str) -> bool,
    done: bool,
) -> Option<u32> {
    let mut only = None;
    let mut several = false;
    for task in of_text(text).filter(|task| wanted(&task.text)) {
        if Some(task.line) == line {
            // Ticked already: another one with the same words is not meant.
            return (task.done != done).then_some(task.line);
        }
        if task.done != done {
            several |= only.replace(task.line).is_some();
        }
    }
    only.filter(|_| !several)
}

/// The text of a note as its editor has it: the version with what was typed
/// since.
pub fn typed(version: &str, info: &ObjectInfo) -> Option<String> {
    let draft = Draft::of(info).filter(|draft| draft.base == info.head)?;
    draft::apply(version, &draft.change)
}

/// At most [`MAX_NOTE`] bytes of a version, and whether that is all of it.
/// Ends before a character that was cut.
pub async fn read(
    data: &data_object::Client,
    version: VersionId,
    size: u64,
) -> Option<(String, bool)> {
    let whole = size <= MAX_NOTE as u64;
    let wanted = size.min(MAX_NOTE as u64) as usize;
    let mut bytes = Vec::new();
    // The head is what `read` reads; the caller has just asked which it is.
    while bytes.len() < wanted {
        let length = (wanted - bytes.len()).min(48 << 10) as u32;
        let part = data.read(bytes.len() as u64, length).await.ok()?;
        if part.is_empty() {
            break;
        }
        bytes.extend(part);
    }
    // Somebody has written meanwhile: the parts may not belong together.
    (data.info().await.ok()?.head == version).then_some(())?;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let good = error.utf8_error().valid_up_to();
            // Only the last character may be cut; else it is no text.
            (!whole && error.utf8_error().error_len().is_none()).then_some(())?;
            let mut bytes = error.into_bytes();
            bytes.truncate(good);
            String::from_utf8(bytes).ok()?
        }
    };
    Some((text, whole))
}

struct Cached {
    head: VersionId,
    draft: Option<Value>,
    tasks: Rc<[Task]>,
}

/// The tasks of notes, read once for every state of each.
#[derive(Default)]
pub struct Index {
    notes: RefCell<BTreeMap<ObjectId, Cached>>,
}

fn draft_of(info: &ObjectInfo) -> Option<&Value> {
    let property = info.properties.iter().find(|p| p.name == DRAFT);
    property.map(|property| &property.value)
}

impl Index {
    /// The tasks of a note as [`Index::update`] has last seen it.
    pub fn tasks(&self, note: ObjectId) -> Option<Rc<[Task]>> {
        let notes = self.notes.borrow();
        notes.get(&note).map(|cached| cached.tasks.clone())
    }

    /// Forgets all notes but these.
    pub fn keep<'a>(&self, notes: impl Iterator<Item = &'a ObjectInfo>) {
        let mut present: Vec<ObjectId> = notes.map(|info| info.id).collect();
        present.sort_unstable();
        let mut known = self.notes.borrow_mut();
        known.retain(|id, _| present.binary_search(id).is_ok());
    }

    /// Reads what has changed among these. A note that cannot be read has no
    /// tasks until it changes. `author` is who reads.
    pub async fn update<'a>(
        &self,
        store: &object_store::Client,
        notes: impl Iterator<Item = &'a ObjectInfo>,
        author: &str,
    ) {
        for info in notes {
            let same = self.notes.borrow().get(&info.id).is_some_and(|cached| {
                cached.head == info.head && cached.draft.as_ref() == draft_of(info)
            });
            if same {
                continue;
            }
            // Gone or written meanwhile: the next change brings it.
            let Some((info, tasks)) = Self::read_note(store, info.id, author).await else {
                continue;
            };
            let cached = Cached {
                head: info.head,
                draft: draft_of(&info).cloned(),
                tasks: tasks.into(),
            };
            self.notes.borrow_mut().insert(info.id, cached);
        }
    }

    async fn read_note(
        store: &object_store::Client,
        note: ObjectId,
        author: &str,
    ) -> Option<(ObjectInfo, Vec<Task>)> {
        let access = Access {
            read: true,
            ..Access::default()
        };
        let data = store.open(note, access, author).await.ok()?.into_client();
        let info = data.info().await.ok()?;
        let Some((mut text, whole)) = read(&data, info.head, info.size).await else {
            // Damaged or no text: not asked again until it changes.
            return Some((info, Vec::new()));
        };
        if let Some(typed) = typed(&text, &info).filter(|_| whole) {
            text = typed;
        }
        let tasks = of_text(&text).take(MAX_OF_NOTE).collect();
        Some((info, tasks))
    }
}

/// Words as tasks are compared: without case, marks and umlaut dots.
fn words(text: &str) -> Vec<String> {
    let folded: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'ä' => 'a',
            'ö' => 'o',
            'ü' => 'u',
            c => c,
        })
        .collect();
    let words = folded.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|word| !word.is_empty())
        .map(String::from)
        .collect()
}

/// How well a task fits what somebody calls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    /// Only parts of words: enough to ask, never to tick.
    Part,
    /// All the words, as words of their own.
    Words,
    /// The task is called exactly this.
    Exact,
}

/// A name for a task, such as `den Rosmarin`.
pub struct Wanted(Vec<String>);

impl Wanted {
    pub fn new(name: &str) -> Option<Wanted> {
        const ARTICLES: [&str; 11] = [
            "der", "die", "das", "den", "dem", "ein", "eine", "einen", "the", "a", "an",
        ];
        let mut words = words(name);
        if words.len() > 1 && ARTICLES.contains(&words[0].as_str()) {
            words.remove(0);
        }
        (!words.is_empty()).then_some(Wanted(words))
    }

    pub fn fit(&self, task: &str) -> Option<Fit> {
        let own = words(task);
        if own == self.0 {
            return Some(Fit::Exact);
        }
        if self.0.iter().all(|word| own.contains(word)) {
            return Some(Fit::Words);
        }
        let part =
            |word: &String| word.chars().count() >= 3 && own.iter().any(|o| o.contains(word));
        self.0.iter().all(part).then_some(Fit::Part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const TEXT: &str =
        "# Liste\n- [ ] Milch\n  * [x] Brot\n- [ ]\nText - [ ] nein\n- [ ] Äpfel\r\n";

    #[test]
    fn links_in_a_task_are_their_names() {
        let link = "[Planung](synordel:000102030405060708090a0b0c0d0e0f)";
        let text = alloc::format!("- [ ] {link} lesen");
        let task = of_text(&text).next().unwrap();
        assert_eq!(task.text, "Planung lesen");
        // Named by what is seen, ticked in the source.
        let wanted = Wanted::new("Planung lesen").unwrap();
        assert_eq!(wanted.fit(&task.text), Some(Fit::Exact));
        let same = |words: &str| words == task.text;
        let line = find(&text, Some(1), same, true).unwrap();
        assert_eq!(
            set(&text, line, true).unwrap(),
            alloc::format!("- [x] {link} lesen")
        );
        // The id is no word of the task.
        assert_eq!(Wanted::new("synordel").unwrap().fit(&task.text), None);
    }

    #[test]
    fn tasks_of_a_text() {
        let found: Vec<(u32, bool, String)> =
            of_text(TEXT).map(|t| (t.line, t.done, t.text)).collect();
        assert_eq!(
            found,
            vec![
                (2, false, "Milch".into()),
                (3, true, "Brot".into()),
                (6, false, "Äpfel".into())
            ]
        );
        for no in ["-[ ] a", "- [y] a", "- [ ]a", "- [", "[ ] a", "- [ä] a"] {
            assert_eq!(line_of(no), None, "{no}");
        }
        assert!(shown(&"ä".repeat(999)).chars().count() == MAX_SHOWN + 1);
    }

    #[test]
    fn a_tick_changes_one_sign() {
        let ticked = set(TEXT, 6, true).unwrap();
        assert_eq!(ticked, TEXT.replace("- [ ] Äpfel", "- [x] Äpfel"));
        assert_eq!(set(&ticked, 6, false).unwrap(), TEXT);
        assert_eq!(set(TEXT, 1, true), None);
        assert_eq!(set(TEXT, 0, true), None);
        assert_eq!(set(TEXT, 99, true), None);
        assert_eq!(set("- [ ]", 1, true).as_deref(), Some("- [x]"));
    }

    #[test]
    fn a_changed_line_is_not_guessed() {
        let milk = |task: &str| task == "Milch";
        assert_eq!(find(TEXT, Some(2), milk, true), Some(2));
        // Moved: there is only one.
        assert_eq!(find(TEXT, Some(1), milk, true), Some(2));
        // Changed, ticked already, or two of them.
        assert_eq!(find(TEXT, Some(2), |t| t == "Mehl", true), None);
        assert_eq!(find(TEXT, Some(3), |t| t == "Brot", true), None);
        let twice = "- [ ] Ei\nx\n- [ ] Ei";
        assert_eq!(find(twice, Some(2), |t| t == "Ei", true), None);
        assert_eq!(find(twice, Some(3), |t| t == "Ei", true), Some(3));
    }

    #[test]
    fn names_of_tasks() {
        let fit = |name: &str, task: &str| Wanted::new(name).unwrap().fit(task);
        assert_eq!(fit("rosmarin", "Rosmarin"), Some(Fit::Exact));
        assert_eq!(fit("den Rosmarin", "Rosmarin, 1 Stück"), Some(Fit::Words));
        assert_eq!(fit("apfel", "Äpfel"), Some(Fit::Exact));
        assert_eq!(fit("Ros", "Rosmarin, 1 Stück"), Some(Fit::Part));
        assert_eq!(fit("Salbei", "Rosmarin"), None);
        assert!(Wanted::new(" - ").is_none());
    }
}
