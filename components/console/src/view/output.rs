//! Commands with their results.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::{ActionDescriptor, Effect};
use synordel_appkit::contracts::common::Value;
use synordel_appkit::ui::*;
use synordel_appkit::{effect_badge, glyph, kind_name, object_menu};
use synordel_i18n::Locale;

use super::prompt::highlighted;
use super::{Block, Console, Message, State, command_for};
use crate::data::{Data, Fact, Format, write};
use crate::run::{Output, Report};
use crate::texts::Texts;

const ROW: i32 = 28;
/// Rows of a table before it scrolls by itself.
const ROWS: usize = 14;
/// Reports shown one by one.
const REPORTS: usize = 6;
/// Lines of a text shown at once.
const LINES: usize = 400;

fn report_line(report: &Report) -> Element<Message> {
    let (name, tone) = match (report.preview, report.effect) {
        (true, Effect::Irreversible) => ("warning", Tone::Warning),
        (true, _) => ("view", Tone::TextSecondary),
        (false, _) => ("check", Tone::Success),
    };
    row![
        icon(name).tone(tone),
        text(report.text.as_str())
            .wrap()
            .selectable()
            .element()
            .grow(1),
    ]
    .gap(8)
    .align_items(Align::Start)
    .into()
}

impl Console {
    pub(super) fn view_block(&self, block: &Rc<Block>, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let blame = match &block.state {
            State::Failed(failure) => failure.span.as_ref(),
            _ => None,
        };
        let (number, line) = (block.number, block.line.clone());
        let menu = move || {
            Menu::new()
                .item(t.view_copy(), Message::CopyBlock(number))
                .item(t.view_again(), Message::Edit(line.clone()))
                .icon("restart")
        };
        let undo: Option<Element<Message>> = match &block.state {
            _ if block.undone => Some(
                badge(t.note_undone())
                    .icon("undo")
                    .tone(Tone::TextSecondary)
                    .into(),
            ),
            State::Done(output) if !output.undo.is_empty() => Some(
                button(t.view_undo())
                    .compact()
                    .icon("undo")
                    .on_press(Message::Undo(number))
                    .into(),
            ),
            _ => None,
        };
        let head = row![
            icon("chevron-right").tone(Tone::TextSecondary),
            rich_text(highlighted(&block.line, blame))
                .selectable()
                .element()
                .grow(1),
        ]
        .push_some(undo)
        .gap(8)
        .context_menu(menu);
        let body: Element<Message> = match &block.state {
            State::Running => working().label(t.view_running()).max_width(240),
            State::Failed(failure) => row![
                icon("error").tone(Tone::Danger),
                text(failure.text.as_str())
                    .wrap()
                    .selectable()
                    .element()
                    .grow(1),
            ]
            .gap(8)
            .align_items(Align::Start)
            .into(),
            State::Done(output) => self.view_output(block, output, cx),
        };
        col![head, body.padding_each(24, 0, 0, 0)]
            .gap(8)
            .key(block.number)
    }

    fn view_output(&self, block: &Rc<Block>, output: &Output, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let mut parts: Vec<Element<Message>> = Vec::new();
        if output.reports.iter().any(|report| report.preview) {
            let mark = badge(t.note_preview()).icon("view").tone(Tone::AccentText);
            parts.push(mark.align(Align::Start));
        }
        parts.extend(output.reports.iter().take(REPORTS).map(report_line));
        let more = output.reports.len().saturating_sub(REPORTS);
        if more > 0 {
            parts.push(text(t.note_more(more as i64)).secondary().into());
        }
        match &output.data {
            Data::Nothing => {}
            Data::Table(table) if table.rows.is_empty() => {
                parts.push(text(t.note_nothing()).tone(Tone::TextSecondary).into());
            }
            Data::Table(_) => parts.push(self.view_table(block, cx)),
            Data::Facts(facts) => parts.push(view_facts(facts, cx)),
            Data::Help(help) => parts.push(view_help(help, cx)),
            Data::Text(content) => {
                let content = text(content.as_str())
                    .role(TextRole::Reading)
                    .wrap()
                    .max_lines(LINES)
                    .selectable();
                parts.push(content.padding(16).max_width(760).card());
            }
            Data::Value(value) => {
                let value = write(value, Format::Plain, cx.locale, cx.now);
                parts.push(text(value).role(TextRole::Mono).wrap().selectable().into());
            }
        }
        if let Some(note) = &output.note {
            parts.push(text(note.as_str()).tone(Tone::TextSecondary).wrap().into());
        }
        column(parts).gap(8).into()
    }

    fn view_table(&self, block: &Rc<Block>, cx: &Cx) -> Element<Message> {
        let Some((data, sort)) = &block.table else {
            return spacer();
        };
        let (locale, now) = (cx.locale, cx.now);
        let number = block.number;
        // Narrow windows leave out what is furthest right.
        let mut room = cx.width - 60;
        let shown: Vec<usize> = (0..data.columns.len())
            .filter(|&index| {
                let column = &data.columns[index];
                room -= if column.width == 0 { 180 } else { column.width };
                column.shown && (room >= 0 || index == 0)
            })
            .collect();
        let columns: Vec<Column> = shown
            .iter()
            .map(|&index| {
                let column = &data.columns[index];
                let head = Column::new(column.label.as_str()).sortable();
                let head = match column.width {
                    0 => head,
                    width => head.width(width),
                };
                if column.is_number() {
                    head.right()
                } else {
                    head
                }
            })
            .collect();
        let (rows, kinds, places) = (data.rows.clone(), data.columns.clone(), shown.clone());
        let cell = move |row: Row, column: usize| -> Element<Message> {
            let (Some(row), Some(&index)) = (rows.get(row.index), places.get(column)) else {
                return spacer();
            };
            let content = write(&row.cells[index], kinds[index].format, locale, now);
            let first = column == 0;
            match &row.object {
                Some(object) if first => row![
                    icon(glyph(&object.kind)).two_tone(),
                    text(content).element().grow(1)
                ]
                .gap(8)
                .into(),
                _ => {
                    let tone = if first {
                        Tone::Text
                    } else {
                        Tone::TextSecondary
                    };
                    let is_name = matches!(kinds[index].name, "id" | "generation")
                        || !first && kinds[index].name == "name"
                        || kinds[index].name == "action";
                    let content = text(content).tone(tone).tabular();
                    if is_name {
                        content.role(TextRole::Mono).into()
                    } else {
                        content.into()
                    }
                }
            }
        };
        let order = sort.and_then(|(column, ascending)| {
            Some((shown.iter().position(|&index| index == column)?, ascending))
        });
        let (names, by) = (data.rows.clone(), shown.clone());
        let mut view = table(columns, data.rows.len(), cell)
            .row_height(ROW)
            .label(block.line.as_str())
            .multiple()
            .selection(&block.selection)
            .on_select(move |selection| Message::SelectRows(number, selection))
            .on_activate(move |row| Message::Open(number, row))
            .names(move |index| {
                let value = names.get(index).and_then(|row| row.cells.first());
                value.map_or_default(|value| write(value, Format::Plain, locale, now))
            })
            .on_sort(move |column, ascending| {
                let column = by.get(column).copied().unwrap_or(0);
                Message::SortTable(number, column, ascending)
            });
        if let Some((column, ascending)) = order {
            view = view.sorted(column, ascending);
        }
        let height = data.rows.len().min(ROWS) as i32 * ROW + 32;
        let (block, actions) = (block.clone(), self.actions.clone());
        view.element()
            .height(height)
            .shortcut_when_selected(!block.selection.is_empty(), Message::CopyRows(number))
            .context_menu(move || row_menu(&block, &actions, locale))
    }
}

/// `shortcut` only while there is something to copy: the input needs the same
/// keys otherwise.
trait When {
    fn shortcut_when_selected(self, selected: bool, message: Message) -> Element<Message>;
}

impl When for Element<Message> {
    fn shortcut_when_selected(self, selected: bool, message: Message) -> Element<Message> {
        if selected {
            self.shortcut(Shortcut::ctrl('c'), message)
        } else {
            self
        }
    }
}

/// Menu of a row: its actions as commands to complete.
fn row_menu(block: &Block, actions: &[ActionDescriptor], locale: Locale) -> Menu<Message> {
    let t = Texts::new(locale);
    let copy = Menu::new()
        .item(t.view_copy(), Message::CopyRows(block.number))
        .shortcut(Shortcut::ctrl('c'));
    let object = block.table.as_ref().and_then(|(table, _)| {
        let row = table.rows.get(block.selection.caret()?)?;
        row.object.clone()
    });
    let Some(object) = object else {
        return copy;
    };
    let mut menu = object_menu(actions, &object.kind, locale, |action| {
        Message::Edit(command_for(&action.id, &object.name))
    });
    menu = menu
        .separator()
        .item(t.view_copy(), Message::CopyRows(block.number));
    menu.shortcut(Shortcut::ctrl('c'))
}

fn view_facts(facts: &[Fact], cx: &Cx) -> Element<Message> {
    let cells = facts.iter().flat_map(|fact| -> [Element<Message>; 2] {
        let value = write(&fact.value, fact.format, cx.locale, cx.now);
        [
            text(fact.label.as_str()).tone(Tone::TextSecondary).into(),
            text(value).tabular().selectable().into(),
        ]
    });
    grid([Track::Auto, Track::Share(1)], cells)
        .gaps(24, 6)
        .into()
}

fn view_help(help: &ActionDescriptor, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let mut example = String::from(help.id.as_str());
    for parameter in help
        .parameters
        .iter()
        .filter(|parameter| parameter.required)
    {
        example.push_str(&alloc::format!(" {}:…", parameter.name));
    }
    let mut cells: Vec<Element<Message>> = Vec::new();
    for parameter in &help.parameters {
        let mut detail = String::from(match parameter.required {
            true => t.view_required(),
            false => t.view_optional(),
        });
        if parameter.many {
            detail.push_str(", ");
            detail.push_str(t.view_several());
        }
        let choices: Vec<&str> = parameter
            .choices
            .iter()
            .map(|choice| match &choice.value {
                Value::Text(value) => value.as_str(),
                _ => choice.label.as_str(),
            })
            .collect();
        let kinds = parameter
            .kinds
            .iter()
            .map(|kind| kind_name(kind, cx.locale));
        let known: Vec<&str> = choices.into_iter().chain(kinds).collect();
        if !known.is_empty() {
            detail.push_str(": ");
            detail.push_str(&known.join(", "));
        }
        cells.push(text(parameter.name.as_str()).role(TextRole::Mono).into());
        cells.push(text(parameter.label.as_str()).into());
        cells.push(text(detail).tone(Tone::TextSecondary).wrap().into());
    }
    let arguments: Element<Message> = if cells.is_empty() {
        text(t.view_no_arguments()).tone(Tone::TextSecondary).into()
    } else {
        grid([Track::Auto, Track::Auto, Track::Share(1)], cells)
            .gaps(24, 6)
            .into()
    };
    col![
        row![
            icon(&help.icon).two_tone(),
            text(help.label.as_str())
                .role(TextRole::Strong)
                .element()
                .grow(1),
            effect_badge(help.effect, cx.locale),
        ]
        .gap(8),
    ]
    .push_some(
        (help.description != help.label && !help.description.is_empty()).then(|| {
            text(help.description.as_str())
                .tone(Tone::TextSecondary)
                .wrap()
        }),
    )
    .push(rich_text(highlighted(&example, None)).selectable())
    .push(arguments)
    .gap(12)
    .padding(16)
    .max_width(760)
    .card()
}
