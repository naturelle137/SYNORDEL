//! What tiles show of their objects: the small picture of an image, and in
//! larger tiles the text of a note, the picture or the first objects of a
//! collection. Read only for tiles in view and only as much as they can show,
//! one after the other, so that an object that is damaged, huge or hostile
//! costs its own tile and no more. Pictures are decoded by another component.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_action_kit::tasks;

use synordel_appkit::contracts::common::{ObjectId, Size, Value};
use synordel_appkit::contracts::storage::object_store::Access;
use synordel_appkit::contracts::storage::{ObjectInfo, Query, VersionId, data_object};
use synordel_appkit::ui::Picture;
use synordel_objects_ui::content;
use synordel_objects_ui::draft::{DRAFT, Draft};
use synordel_objects_ui::{links, markup};
use synordel_rt::time::timeout;

use crate::arrange::HEIGHT as LINE_TILE;
use crate::contexts::{AUTHOR, COLLECTION, KIND};
use crate::layout::Tile;
use crate::shell::Shell;

/// Logical size of the picture in the smallest tile.
pub const WIDTH: i32 = 48;
pub const HEIGHT: i32 = 36;

/// A tile higher than this shows what is in its object.
const WITH_CONTENT: i32 = LINE_TILE + 32;
/// Bytes read of a text; tasks of a longer one are not counted.
const TEXT: u32 = 32 << 10;
/// Lines of a text kept for a tile, more than the highest one shows.
const LINES: usize = 48;
/// Characters of a line kept, more than the widest tile shows in a few lines.
const LINE: usize = 400;
/// Objects of a collection that are named.
const MEMBERS: u32 = 40;
/// Largest picture decoded for one tile, and all of them together, in device
/// pixels: tiles may lie on top of each other, and the desktop has a budget.
const PICTURE: (u32, u32) = (1280, 960);
const PICTURES: u64 = 12 << 20;
/// An object that takes longer goes without a preview.
const PATIENCE: Duration = Duration::from_secs(5);
/// What the plane is taken for before its size is known.
const PLANE: (i32, i32) = (1280, 800);

/// Whether a tile of this size shows the content of such an object.
pub fn shows_content((_, height): (i32, i32), kind: &str) -> bool {
    let known = kind.starts_with("image/") || kind.starts_with("text/") || kind == COLLECTION;
    height >= WITH_CONTENT && known
}

/// Everything a preview depends on.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    head: VersionId,
    draft: Option<Value>,
    /// Device pixels a picture has to fill; nothing for other contents.
    picture: (u32, u32),
    /// For collections, whose members change without them.
    changes: u64,
}

#[derive(Clone)]
pub enum Content {
    Picture(Picture),
    /// The text as far as a tile shows it, or the open tasks and how many of
    /// all are done.
    Note {
        text: Rc<str>,
        tasks: Option<(i64, i64)>,
        /// The task each line of `text` stands for, to tick it.
        open: Rc<[Option<Task>]>,
    },
    /// A line for each.
    Members(Rc<str>),
    Failed,
}

/// A task as `task.tick` wants it named: its line in the note and its words.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub line: u32,
    pub words: String,
}

pub struct Excerpt {
    pub text: String,
    pub tasks: Option<(i64, i64)>,
    pub open: Vec<Option<Task>>,
}

/// What is known about the content of an object.
pub struct Preview {
    pub key: Key,
    pub content: Content,
}

/// The lines of a note a tile shows, and its tasks. `whole` if `text` is all
/// of it.
fn excerpt_of(text: &str, whole: bool) -> Excerpt {
    let (mut done, mut open) = (0, 0);
    for line in text.lines() {
        match markup::line(line).kind {
            markup::Kind::Task(true) => done += 1,
            markup::Kind::Task(false) => open += 1,
            _ => {}
        }
    }
    let has_tasks = done + open > 0;
    let is_open = |line: &(usize, &str)| markup::line(line.1).kind == markup::Kind::Task(false);
    let mut out = String::new();
    let mut open_tasks = Vec::new();
    let lines = text.lines().enumerate();
    let lines = lines.filter(|line| !has_tasks || is_open(line));
    for (number, line) in lines.take(LINES) {
        if has_tasks {
            // A box without words is no task.
            let words = tasks::line_of(line).map(|task| tasks::shown(&line[task.text..]));
            let words = words.filter(|words| !words.is_empty());
            open_tasks.push(words.map(|words| Task {
                line: number as u32 + 1,
                words,
            }));
        }
        // A tile shows what links say.
        let line = links::plain(line);
        if !out.is_empty() {
            out.push('\n');
        }
        let end = line
            .char_indices()
            .nth(LINE)
            .map_or(line.len(), |(at, _)| at);
        out.push_str(&line[..end]);
    }
    // A count of the beginning only would be wrong.
    let tasks = (has_tasks && whole).then_some((done, done + open));
    Excerpt {
        text: out,
        tasks,
        open: open_tasks,
    }
}

/// The key the preview of a tile should have, if it has one.
fn wanted(tile: &Tile, object: &ObjectInfo, scale: u32, changes: u64) -> Option<Key> {
    let large = shows_content(tile.size(), &object.kind);
    let image = object.kind.starts_with("image/");
    if !large && !image {
        return None;
    }
    let device = |v: i32| v.max(1) as u32 * scale / 100;
    let picture = match (image, large) {
        // The small tile shows the middle; a wide picture has to be high
        // enough.
        (true, false) => (device(WIDTH * 2), device(HEIGHT * 2)),
        (true, true) => (
            device(tile.width - 16).min(PICTURE.0),
            device(tile.height - LINE_TILE - 8).min(PICTURE.1),
        ),
        (false, _) => (0, 0),
    };
    let text = object.kind.starts_with("text/");
    let draft = object.properties.iter().find(|p| p.name == DRAFT);
    Some(Key {
        head: object.head,
        draft: draft.filter(|_| text).map(|p| p.value.clone()),
        picture,
        changes: if object.kind == COLLECTION {
            changes
        } else {
            0
        },
    })
}

impl Shell {
    /// Has everything read that the tiles in view show and is not known yet.
    pub(crate) fn load_previews(self: &Rc<Self>) {
        self.forget_previews();
        if self.previewing.replace(true) {
            // The running task looks again when it is done.
            return;
        }
        self.spawn(|shell| async move {
            while let Some((object, key)) = shell.next_preview() {
                let content = timeout(PATIENCE, shell.read_preview(&object, &key)).await;
                let content = content.ok().flatten().unwrap_or(Content::Failed);
                shell.keep_preview(object.id, Preview { key, content });
            }
            shell.previewing.set(false);
        });
    }

    fn keep_preview(&self, id: ObjectId, new: Preview) {
        let same = {
            let state = self.state.borrow();
            let old = state.previews.get(&id).map(|preview| &preview.content);
            match (old, &new.content) {
                (Some(Content::Members(a)), Content::Members(b)) => a == b,
                (
                    Some(Content::Note { text, tasks, open }),
                    Content::Note {
                        text: b,
                        tasks: c,
                        open: d,
                    },
                ) => text == b && tasks == c && open == d,
                _ => false,
            }
        };
        if same {
            // Nothing to draw anew.
            self.state.borrow_mut().previews.insert(id, new);
        } else {
            self.change(|state| state.previews.insert(id, new));
        }
    }

    /// The tiles of the current context that are in view, with their objects.
    fn in_view(&self) -> impl Iterator<Item = (Tile, Rc<ObjectInfo>)> {
        let state = self.state.borrow();
        let (x, y) = (-state.pan.0, -state.pan.1);
        let (w, h) = match state.plane {
            (0, _) | (_, 0) => PLANE,
            plane => plane,
        };
        let context = state.current().cloned();
        let tiles = context.map(|context| {
            let tiles = context.tiles.clone().into_iter();
            let tiles = tiles.filter(move |t| {
                t.x < x + w && t.x + t.width > x && t.y < y + h && t.y + t.height > y
            });
            tiles.filter_map(move |t| Some((t, context.member(t.object)?.clone())))
        });
        tiles.into_iter().flatten()
    }

    /// Large pictures and texts are not kept for what nobody sees.
    fn forget_previews(&self) {
        let mut seen: alloc::vec::Vec<ObjectId> = self.in_view().map(|(t, _)| t.object).collect();
        seen.sort_unstable_by_key(|id| id.bytes);
        let mut state = self.state.borrow_mut();
        state.previews.retain(|id, preview| {
            let small = preview.key.picture.1 > 0 && preview.key.picture.0 <= 4 * WIDTH as u32 * 2;
            small || seen.binary_search_by_key(&id.bytes, |id| id.bytes).is_ok()
        });
    }

    /// Pixels of the pictures kept for other objects.
    fn picture_pixels(&self, except: ObjectId) -> u64 {
        let state = self.state.borrow();
        let others = state.previews.iter().filter(|(id, _)| **id != except);
        let pictures = others.filter_map(|(_, preview)| match &preview.content {
            Content::Picture(picture) => {
                Some(u64::from(picture.width()) * u64::from(picture.height()))
            }
            _ => None,
        });
        pictures.sum()
    }

    /// What could not be read may be readable by a store that has started
    /// again.
    pub(crate) fn retry_previews(&self) {
        let mut state = self.state.borrow_mut();
        let previews = &mut state.previews;
        previews.retain(|_, preview| !matches!(preview.content, Content::Failed));
    }

    fn next_preview(&self) -> Option<(Rc<ObjectInfo>, Key)> {
        let (scale, changes) = (self.state.borrow().preferences.scale, self.changes.get());
        let mut stale = None;
        for (tile, object) in self.in_view() {
            let Some(key) = wanted(&tile, &object, scale, changes) else {
                continue;
            };
            let state = self.state.borrow();
            match state.previews.get(&object.id) {
                // What shows nothing yet goes first.
                None => return Some((object.clone(), key)),
                Some(preview) if preview.key != key => {
                    stale.get_or_insert_with(|| (object.clone(), key));
                }
                Some(_) => {}
            }
        }
        stale
    }

    async fn open_data(&self, object: ObjectId) -> Option<data_object::Client> {
        let store = self.links.storage.client().await?;
        let access = Access {
            read: true,
            ..Access::default()
        };
        let data = store.open(object, access, AUTHOR).await.ok()?;
        Some(data.into_client())
    }

    async fn read_preview(&self, object: &ObjectInfo, key: &Key) -> Option<Content> {
        if object.kind == COLLECTION {
            return self.read_members(object.id).await;
        }
        let data = self.open_data(object.id).await?;
        if key.picture != (0, 0) {
            let asked = u64::from(key.picture.0) * u64::from(key.picture.1);
            // Without room for it in full, it is as small as in the smallest
            // tile.
            let (width, height) = match self.picture_pixels(object.id) + asked > PICTURES {
                true => (WIDTH as u32 * 2, HEIGHT as u32 * 2),
                false => key.picture,
            };
            let limit = Size { width, height };
            let decoded = content::decode(&self.links.decoders, &data, None, Some(limit));
            return Some(Content::Picture(decoded.await.ok()?.picture));
        }
        let mut text = content::beginning(&data, TEXT).await.ok()?;
        let mut whole = object.size <= u64::from(TEXT);
        // What was typed and is not a version yet. A draft of another version
        // is not the text of this one.
        if let Some(draft) = Draft::of(object).filter(|draft| draft.base == object.head)
            && let Some(typed) = draft.on_beginning(&text, whole)
        {
            (text, whole) = typed;
        }
        let excerpt = excerpt_of(&text, whole);
        Some(Content::Note {
            text: excerpt.text.into(),
            tasks: excerpt.tasks,
            open: excerpt.open.into(),
        })
    }

    async fn read_members(&self, collection: ObjectId) -> Option<Content> {
        let store = self.links.storage.client().await?;
        let query = Query {
            collection: Some(collection),
            limit: MEMBERS,
            ..Query::default()
        };
        let members = store.query(&query).await.ok()?;
        let mut names = String::new();
        for member in members.iter().filter(|member| member.kind != KIND) {
            if !names.is_empty() {
                names.push('\n');
            }
            // The room of the sign before each.
            names.push_str("- ");
            let name = member.name.chars().take(LINE);
            names.extend(name.map(|c| if c.is_control() { ' ' } else { c }));
        }
        Some(Content::Members(names.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_are_counted_and_the_open_ones_kept() {
        let text = "# Umzug\n- [x] Kisten\n- [ ] Strom\nText\n  - [ ] [[Wasser]]\r\n- [ ] ";
        let found = excerpt_of(text, true);
        assert_eq!(found.text.lines().count(), 3);
        assert_eq!(found.tasks, Some((1, 4)));
        let task = |line, words: &str| {
            Some(Task {
                line,
                words: words.into(),
            })
        };
        // Named as `task.tick` finds them: by line and the words as shown.
        assert_eq!(found.open[0], task(3, "Strom"));
        assert_eq!(found.open[1].as_ref().map(|t| t.line), Some(5));
        assert_eq!(found.open[2], None);
        let shown = tasks::of_text(text).filter(|t| !t.done);
        let shown: Vec<Task> = shown
            .map(|t| Task {
                line: t.line,
                words: t.text,
            })
            .collect();
        assert_eq!(
            found.open.iter().flatten().cloned().collect::<Vec<_>>(),
            shown
        );
        assert_eq!(excerpt_of(text, false).tasks, None);
        let all = excerpt_of("- [x] a", true);
        assert_eq!((all.text.as_str(), all.tasks), ("", Some((1, 1))));
        let plain = excerpt_of("# A\n\nB", true);
        assert_eq!((plain.text.as_str(), plain.tasks), ("# A\n\nB", None));
        assert!(plain.open.is_empty());
    }

    #[test]
    fn a_hostile_text_is_cut() {
        let text = "ä".repeat(10_000) + &"\nx".repeat(10_000);
        let shown = excerpt_of(&text, false).text;
        assert_eq!(shown.lines().count(), LINES);
        assert_eq!(shown.lines().next().map(|l| l.chars().count()), Some(LINE));
    }
}
