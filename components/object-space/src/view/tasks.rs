//! The list of open tasks.

use synordel_appkit::ui::*;

use super::words::{place_icon, place_name};
use crate::place::Place;
use crate::space::{Message, ObjectSpace};
use crate::tasks::Row;
use crate::texts::Texts;

pub fn heading(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let scope = space.tasks.context.as_ref().map(|context| {
        let chosen = usize::from(space.tasks.only_context);
        segmented([t.tasks_all(), context.name.as_str()], chosen)
            .on_select(|index| Message::TaskScope(index == 1))
    });
    let count = space.tasks.count() as i64;
    row![
        icon(place_icon(Place::Tasks)).size(20).two_tone(),
        text(place_name(space, Place::Tasks, cx.locale)).role(TextRole::Title),
        text(t.tasks_count(count)).secondary().element().grow(1),
    ]
    .push_some(scope)
    .gap(12)
    .padding_xy(16, 10)
    .min_height(52)
}

pub fn view(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let tasks = &space.tasks;
    if tasks.rows.is_empty() {
        if !tasks.read {
            return col![spacer(), working().label(t.loading()), spacer()].padding(48);
        }
        let context = tasks.context.as_ref().filter(|_| tasks.only_context);
        let sentence = match context {
            Some(context) => t.tasks_none_in(context.name.as_str()),
            None => t.tasks_none().into(),
        };
        return empty_state("check", sentence).element().fill();
    }
    let (rows, names) = (tasks.rows.clone(), tasks.rows.clone());
    let locale = cx.locale;
    list(tasks.rows.len(), move |row| match &rows[row.index] {
        Row::Note(info) => row![
            icon("note").two_tone(),
            text(info.name.as_str())
                .role(TextRole::Label)
                .element()
                .grow(1),
        ]
        .gap(8)
        .padding_xy(16, 0)
        .fill_height(),
        Row::Task(_, task) => {
            let index = row.index;
            let name = Texts::new(locale).tasks_tick(task.text.as_str());
            row![
                checkbox("", false)
                    .name(name)
                    .on_change(move |_| Message::TickTask(index)),
                text(task.text.as_str()).element().grow(1),
            ]
            .gap(12)
            .padding_each(40, 0, 16, 0)
            .fill_height()
        }
    })
    .row_height(34)
    .label(place_name(space, Place::Tasks, cx.locale))
    .names(move |index| match &names[index] {
        Row::Note(info) => info.name.clone(),
        Row::Task(_, task) => task.text.clone(),
    })
    .selection(&tasks.selection)
    .on_select(Message::SelectTask)
    .on_activate(Message::OpenTask)
    .on_space(Message::TickTask)
    .id("center")
}
