//! Trees: nested entries that can be opened.

use super::list::Selection;
use super::rows::{Row, RowKey, Rows};
use crate::context::PointerAction;
use crate::element::{Children, Element, ElementExt, Limits, Role, Size, Widget};
use crate::input::{Button, Key};
use crate::theme::{TextRole, Tone};
use crate::{Event, EventCx, LayoutCx, PaintCx};
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use synordel_gfx::Icon;

/// Entry of a tree with its children.
#[derive(Clone, Debug)]
pub struct TreeNode {
    id: u64,
    label: String,
    icon: Option<&'static str>,
    detail: String,
    children: Vec<TreeNode>,
}

impl TreeNode {
    /// `id` identifies the entry in messages; unique in the tree.
    pub fn new(id: u64, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            icon: None,
            detail: String::new(),
            children: Vec::new(),
        }
    }

    pub fn icon(self, icon: &'static str) -> Self {
        Self {
            icon: Some(icon),
            ..self
        }
    }

    /// Secondary text at the right.
    pub fn detail(self, detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            ..self
        }
    }

    pub fn children(self, children: impl IntoIterator<Item = TreeNode>) -> Self {
        Self {
            children: children.into_iter().collect(),
            ..self
        }
    }
}

/// Visible entry.
struct Flat {
    id: u64,
    depth: usize,
    parent: Option<usize>,
    /// `None` = has no children.
    open: Option<bool>,
    label: String,
    icon: Option<&'static str>,
    detail: String,
}

pub struct Tree<M> {
    entries: Vec<Flat>,
    label: String,
    selected: Option<u64>,
    on_select: Option<Rc<dyn Fn(u64) -> M>>,
    on_toggle: Option<Rc<dyn Fn(u64) -> M>>,
    on_activate: Option<Rc<dyn Fn(u64) -> M>>,
}

/// Tree of `roots`. `open` holds the ids of opened entries; the application
/// changes it when [`Tree::on_toggle`] sends one.
pub fn tree<M>(roots: impl IntoIterator<Item = TreeNode>, open: &BTreeSet<u64>) -> Tree<M> {
    fn add(
        node: TreeNode,
        depth: usize,
        parent: Option<usize>,
        open: &BTreeSet<u64>,
        out: &mut Vec<Flat>,
    ) {
        let is_open = open.contains(&node.id);
        let own = out.len();
        out.push(Flat {
            id: node.id,
            depth,
            parent,
            open: (!node.children.is_empty()).then_some(is_open),
            label: node.label,
            icon: node.icon,
            detail: node.detail,
        });
        if is_open {
            for child in node.children {
                add(child, depth + 1, Some(own), open, out);
            }
        }
    }
    let mut entries = Vec::new();
    for root in roots {
        add(root, 0, None, open, &mut entries);
    }
    Tree {
        entries,
        label: String::new(),
        selected: None,
        on_select: None,
        on_toggle: None,
        on_activate: None,
    }
}

impl<M: Clone + 'static> Tree<M> {
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    pub fn selected(self, id: Option<u64>) -> Self {
        Self {
            selected: id,
            ..self
        }
    }

    pub fn on_select(self, message: impl Fn(u64) -> M + 'static) -> Self {
        Self {
            on_select: Some(Rc::new(message)),
            ..self
        }
    }

    /// An entry was opened or closed.
    pub fn on_toggle(self, message: impl Fn(u64) -> M + 'static) -> Self {
        Self {
            on_toggle: Some(Rc::new(message)),
            ..self
        }
    }

    /// Double click or Enter.
    pub fn on_activate(self, message: impl Fn(u64) -> M + 'static) -> Self {
        Self {
            on_activate: Some(Rc::new(message)),
            ..self
        }
    }
}

impl<M: Clone + 'static> From<Tree<M>> for Element<M> {
    fn from(tree: Tree<M>) -> Self {
        let entries = Rc::new(tree.entries);
        let (of_rows, toggle) = (entries.clone(), tree.on_toggle.clone());
        let mut rows = Rows::new(Role::Tree, entries.len(), move |row: Row| {
            let entry = &of_rows[row.index];
            let branch = Branch {
                open: entry.open,
                message: toggle.as_ref().map(|t| t(entry.id)),
            };
            let detail = (!entry.detail.is_empty()).then(|| {
                crate::text(entry.detail.as_str())
                    .secondary()
                    .element()
                    .shrink(false)
            });
            crate::row([Element::new(branch)])
                .push_some(entry.icon.map(crate::icon))
                .push(
                    crate::text(entry.label.as_str())
                        .role(TextRole::Body)
                        .element()
                        .grow(1),
                )
                .push_some(detail)
                .gap(8)
                .padding_each(8 + 16 * entry.depth as i32, 0, 12, 0)
        });
        rows.label = tree.label;
        rows.row_height = 28;
        rows.selection = entries
            .iter()
            .position(|e| Some(e.id) == tree.selected)
            .map_or_else(Selection::none, Selection::single);
        if let Some(on_select) = tree.on_select {
            let entries = entries.clone();
            rows.on_select = Some(Rc::new(move |selection: Selection| {
                let index = selection.caret().unwrap_or(0).min(entries.len() - 1);
                on_select(entries[index].id)
            }));
        }
        let toggle = tree.on_toggle;
        let of_activate = entries.clone();
        let (activate, toggles) = (tree.on_activate, toggle.clone());
        if activate.is_some() || toggles.is_some() {
            rows.on_activate = Some(Rc::new(move |index| {
                let entry = &of_activate[index];
                match (&activate, &toggles) {
                    (Some(activate), _) => activate(entry.id),
                    (None, Some(toggle)) => toggle(entry.id),
                    (None, None) => unreachable!("one of them is set"),
                }
            }));
        }
        let of_names = entries.clone();
        rows.names = Some(Rc::new(move |index| of_names[index].label.clone()));
        rows.on_key = Some(Box::new(move |index, key| {
            let entry = entries.get(index)?;
            let toggle = toggle.as_ref();
            match (key, entry.open) {
                (Key::Right, Some(false)) | (Key::Left, Some(true)) => {
                    toggle.map(|t| RowKey::Send(t(entry.id)))
                }
                (Key::Right, Some(true)) => Some(RowKey::Move(index + 1)),
                (Key::Left, _) => entry.parent.map(RowKey::Move),
                _ => None,
            }
        }));
        Element::new(rows)
    }
}

/// The arrow in front of an entry. Not a stop for the keyboard: the arrow
/// keys of the tree do the same.
struct Branch<M> {
    open: Option<bool>,
    message: Option<M>,
}

impl<M: Clone + 'static> Widget<M> for Branch<M> {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        limits.fit(cx.px(16), cx.px(24))
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let Some(open) = self.open else { return };
        let name = if open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        if let Some(icon) = Icon::named(name) {
            let tone = if cx.is_hovered() {
                Tone::Text
            } else {
                Tone::TextSecondary
            };
            let (side, color) = (cx.px(12), cx.color(tone));
            let size = cx.size();
            cx.icon(
                &icon,
                (size.w - side) / 2,
                (size.h - side) / 2,
                side,
                color,
                color,
            );
        }
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if let Event::Pointer(p) = event
            && let PointerAction::Down(Button::Left, _) = p.action
            && self.open.is_some()
            && let Some(message) = &self.message
        {
            cx.emit(message.clone());
            cx.handled();
        }
    }

    fn takes_pointer(&self) -> bool {
        self.open.is_some()
    }

    fn shrinks(&self) -> bool {
        false
    }
}
