//! What the object space looks like.

mod center;
mod details;
mod exchange;
mod questions;
mod sidebar;
mod tasks;
mod words;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::storage::object_store::Place as Medial;
use synordel_appkit::ui::*;
use synordel_i18n::Locale;
use synordel_objects_ui::drag;

use crate::library::COLLECTION;
use crate::place::{LOOKS, Look, Place, can_be_erased};
use crate::space::{Message, ObjectSpace, look_at};
use crate::texts::Texts;

pub(crate) use center::{MOST_TILES, links};
pub(crate) use words::place_name;

const SIDEBAR: i32 = 216;
const DETAILS: i32 = 312;
/// Below this width the details take the place of the sidebar.
const WIDE: i32 = 980;
/// Below this width there is only one of them besides the middle.
const NARROW: i32 = 760;

const PANEL: Shortcut = Shortcut::ctrl('i');
const FIND: Shortcut = Shortcut::ctrl('f');
const NOTE: Shortcut = Shortcut::ctrl('n');
const NEW_COLLECTION: Shortcut = Shortcut::ctrl('n').with_shift();

/// Places that show no objects have no looks and no details.
fn is_outside(space: &ObjectSpace) -> bool {
    matches!(space.place, Place::Exchange | Place::Tasks) && !space.is_searching()
}

fn has_panel(space: &ObjectSpace) -> bool {
    space.panel && !is_outside(space)
}

fn has_sidebar(space: &ObjectSpace, cx: &Cx) -> bool {
    cx.width >= WIDE || !has_panel(space) || cx.width >= NARROW && !has_panel(space)
}

/// Width of the middle, for the arrangement of tiles without a place.
pub(crate) fn center_width(space: &ObjectSpace, cx: &Cx) -> i32 {
    let mut width = cx.width;
    if has_sidebar(space, cx) {
        width -= SIDEBAR;
    }
    if has_panel(space) {
        width -= DETAILS;
    }
    width
}

pub fn view(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    space
        .drag
        .set_field(!space.is_searching() && space.look() == Look::Field);
    let content: Element<Message> = if space.library.is_none() {
        col![spacer(), working().label(t.loading()), spacer()].padding(48)
    } else {
        let mut parts = row![];
        if has_sidebar(space, cx) {
            parts = parts
                .push(sidebar::view(space, cx).width(SIDEBAR).fill_height())
                .push(vertical_divider());
        }
        let middle = match space.place == Place::Exchange && !space.is_searching() {
            true => exchange::view(space, cx),
            false => col![heading(space, cx)]
                .push_some(warning(space, cx))
                .push(center::view(space, cx).grow(1))
                .element(),
        };
        parts = parts.push(middle.grow(1).fill_height());
        if has_panel(space) {
            parts = parts
                .push(vertical_divider())
                .push(details::view(space, cx).width(DETAILS).fill_height());
        }
        drag::area(&space.drag, parts, Message::Click, Message::Dropped)
    };
    let mut view = col![toolbar(space, cx), divider(), content.grow(1)]
        .push_some(space.connections.notice(cx.locale))
        .element()
        .shortcut(FIND, Message::Find)
        .shortcut(NOTE, Message::NewNote)
        .shortcut(NEW_COLLECTION, Message::NewCollection)
        .shortcut(PANEL, Message::Panel(!space.panel))
        .shortcut(Shortcut::ctrl('z'), Message::Undo)
        .shortcut(Shortcut::ctrl('a'), Message::SelectAll)
        .shortcut(Shortcut::key(Key::Delete), Message::Discard)
        .shortcut(Shortcut::key(Key::F(2)), Message::Rename)
        .shortcut(Shortcut::key(Key::Backspace), Message::Back)
        .shortcut(Shortcut::key(Key::Left).with_alt(), Message::Back)
        .shortcut(Shortcut::key(Key::Right).with_alt(), Message::Forward);
    if space.editing.is_some() || space.name.is_some() {
        view = view.shortcut(Shortcut::key(Key::Escape), Message::EditCancel);
    } else if space.is_searching() {
        view = view.shortcut(Shortcut::key(Key::Escape), Message::LeaveSearch);
    }
    for (look, digit) in LOOKS.into_iter().zip(['1', '2', '3', '4']) {
        view = view.shortcut(Shortcut::ctrl(digit), Message::Look(look));
    }
    stack![view].push_some(questions::view(space, cx)).into()
}

fn hint(label: &str, shortcut: Shortcut, locale: Locale) -> String {
    format!("{label} ({})", shortcut.label(locale))
}

fn toolbar(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let compact = cx.width < WIDE;
    let look = LOOKS.iter().position(|look| *look == space.look());
    let names = [t.look_field(), t.look_list(), t.look_days(), t.look_graph()];
    let icons = ["field-view", "list-view", "timeline", "relation"];
    let looks = match compact {
        // Icons alone need the explanation of a menu.
        true => menu_button(names[look.unwrap_or(0)], {
            move || {
                let mut menu = Menu::new();
                for (index, name) in names.into_iter().enumerate() {
                    menu = menu
                        .item(name, Message::Look(look_at(index)))
                        .icon(icons[index])
                        .checked(Some(index) == look)
                        .shortcut(Shortcut::ctrl(['1', '2', '3', '4'][index]));
                }
                menu
            }
        })
        .into(),
        false => segmented(names, look.unwrap_or(0))
            .icons(icons)
            .on_select(|index| Message::Look(look_at(index)))
            .element(),
    };
    let new = move || {
        Menu::new()
            .item(t.new_note(), Message::NewNote)
            .icon("note")
            .shortcut(NOTE)
            .item(t.new_collection(), Message::NewCollection)
            .icon("collection")
            .shortcut(NEW_COLLECTION)
    };
    let field = text_field(space.query.as_str())
        .icon("discovery")
        .label(t.search())
        .placeholder(t.search_place())
        .clearable(t.search_clear())
        .on_input(Message::Search)
        .on_submit(Message::Results)
        .grow(1)
        .max_width(380)
        .id("search")
        .shortcut(Shortcut::key(Key::Down), Message::Results);
    row![
        icon_button("arrow-left", t.back())
            .enabled(space.can_go_back())
            .on_press(Message::Back)
            .tooltip(hint(
                t.back(),
                Shortcut::key(Key::Left).with_alt(),
                cx.locale
            )),
        field,
        spacer(),
    ]
    .push_some((!is_outside(space)).then_some(looks))
    .extend([
        button(t.create()).primary().icon("plus").menu(new).into(),
        icon_button("info", t.panel())
            .selected(has_panel(space))
            .enabled(!is_outside(space))
            .on_press(Message::Panel(!space.panel))
            .tooltip(hint(t.panel(), PANEL, cx.locale)),
    ])
    .gap(8)
    .padding_xy(8, 6)
    .background(Tone::Plane)
}

/// What is shown, how much of it, and what can be done with several.
fn heading(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let selected = space.selected();
    if selected.len() > 1 {
        return row![
            text(t.selected(selected.len() as i64))
                .role(TextRole::Label)
                .element()
                .grow(1),
        ]
        .extend(several(space, cx))
        .gap(4)
        .padding_xy(16, 6)
        .background(Tone::AccentPlane);
    }
    if space.is_searching() {
        let count = space.found.as_ref().map(|found| found.objects.len());
        let title = match count {
            None => String::from(t.searching()),
            Some(0) => t.search().into(),
            Some(count) => t.found(count as i64, space.query.trim()),
        };
        let scope = matches!(space.place, Place::In(_)).then(|| {
            segmented([t.scope_all(), t.scope_here()], usize::from(space.here))
                .on_select(|index| Message::Scope(index == 1))
        });
        return row![text(title).role(TextRole::Heading).element().grow(1),]
            .push_some(scope)
            .gap(8)
            .padding_xy(16, 10)
            .min_height(52);
    }
    if space.place == Place::Tasks {
        return tasks::heading(space, cx);
    }
    let name = place_name(space, space.place, cx.locale);
    let count = space.rows.len() as i64;
    let glyph = match space.place {
        Place::In(id) => {
            let library = space.library.as_deref();
            let kind = library
                .and_then(|l| l.get(&id))
                .map(|info| info.kind.as_str());
            synordel_appkit::glyph(kind.unwrap_or(COLLECTION))
        }
        place => words::place_icon(place),
    };
    let rows = space.rows.iter();
    let erasable = rows.filter(|info| can_be_erased(&info.kind));
    let all: Vec<ObjectId> = erasable.map(|info| info.id).collect();
    let erase = (space.place == Place::Recovery && !all.is_empty()).then(|| {
        button(t.erase_all())
            .danger()
            .on_press(Message::AskErase(all))
    });
    row![
        icon(glyph).size(20).two_tone(),
        text(name).role(TextRole::Title),
        text(t.objects(count)).secondary().element().grow(1),
    ]
    .push_some(erase)
    .gap(12)
    .padding_xy(16, 10)
    .min_height(52)
}

/// Buttons for several selected objects.
fn several(space: &ObjectSpace, cx: &Cx) -> impl Iterator<Item = Element<Message>> {
    let t = Texts::new(cx.locale);
    let selected = space.selected();
    let ids = crate::space::unique(selected.iter().map(|info| info.id));
    let action = |id: &str| {
        space
            .descriptors
            .iter()
            .find(|action| action.id == id)
            .cloned()
    };
    let mut buttons: alloc::vec::Vec<Element<Message>> = alloc::vec::Vec::new();
    if selected.iter().all(|info| info.recovery) {
        let recover = crate::act::Call::new("object.recover", [crate::act::objects(&ids)]);
        buttons.push(
            button(t.recover())
                .icon("restore")
                .on_press(Message::Do(recover))
                .into(),
        );
        buttons.push(
            button(t.erase())
                .danger()
                .on_press(Message::AskErase(ids))
                .into(),
        );
    } else {
        let export = crate::act::Call::new(crate::act::EXPORT, [crate::act::objects(&ids)]);
        buttons.push(
            button(t.gather())
                .icon("collection")
                .on_press(Message::Pick(crate::space::Purpose::Gather(ids)))
                .into(),
        );
        buttons.push(
            button(t.export())
                .icon("export")
                .on_press(Message::Do(export))
                .into(),
        );
        if let Some(tag) = action("object.tag") {
            buttons.push(
                button(t.tag())
                    .icon("pin")
                    .on_press(Message::Act(alloc::rc::Rc::new(tag)))
                    .into(),
            );
        }
        buttons.push(
            button(t.discard())
                .icon("recovery")
                .on_press(Message::Discard)
                .into(),
        );
    }
    buttons.into_iter()
}

/// Objects that will not survive switching off.
fn warning(space: &ObjectSpace, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    let medium = space.medium.as_ref()?;
    let reason = match medium.place {
        Medial::Disk => return None,
        Medial::NoDisk => t.medium_no_disk(),
        Medial::NoPartition => t.medium_no_partition(),
        Medial::Foreign => t.medium_foreign(),
        Medial::Newer => t.medium_newer(),
        Medial::Damaged => t.medium_damaged(),
        Medial::Failed => t.medium_failed(),
    };
    let line = row![
        icon("warning").tone(Tone::Warning),
        text(t.medium_lost(reason)).wrap().element().grow(1),
    ]
    .gap(8)
    .padding_xy(16, 8)
    .background(Tone::Raised);
    Some(line.key("medium"))
}
