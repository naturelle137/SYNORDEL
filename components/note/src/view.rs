//! What a note looks like.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::ui::*;
use synordel_appkit::{Explain, MAIN, branch_name};
use synordel_objects_ui::markup::{self, Kind};
use synordel_objects_ui::versions;

use crate::linking::LinkMessage;
use crate::note::{Look, Message, Note, Phase, Question};
use crate::texts::Texts;

/// Longest line of text, and the space beside it.
const LINE: i32 = 680;
const SIDE: i32 = 24;
const PANEL: i32 = 300;
/// Below this width the versions take the place of the text.
const NARROW: i32 = 640;

const SHOW_VERSIONS: Shortcut = Shortcut::ctrl('h').with_shift();
const TICK: Shortcut = Shortcut::key(Key::Enter).with_control();
const OPEN_LINK: Shortcut = Shortcut::key(Key::Enter).with_alt();
/// Mentions seen without scrolling, and the height of one.
const REFERENCES: i32 = 3;
const REFERENCE: i32 = 44;

pub fn view(note: &Note, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let content = match &note.phase {
        Phase::Opening => {
            return col![spacer(), working().label(t.opening()), spacer()].padding(48);
        }
        Phase::Empty => empty_state("note", t.none_title())
            .hint(t.none_hint())
            .element()
            .fill(),
        Phase::Closed(problem) => empty_state("warning", t.closed_title())
            .hint(problem.explain(cx.locale))
            .element()
            .fill(),
        Phase::Open => opened(note, cx),
    };
    let view = col![content.grow(1)].push_some(note.connections.notice(cx.locale));
    stack![view].push_some(question(note, cx)).into()
}

fn opened(note: &Note, cx: &Cx) -> Element<Message> {
    let narrow = cx.width < NARROW;
    let text: Element<Message> = match &note.look {
        Some(look) => old_version(note, look, cx),
        None => current(note, cx),
    };
    let content: Element<Message> = if !note.panel {
        text
    } else if narrow {
        col![
            text.grow(1),
            divider(),
            versions_panel(note, cx).height(cx.height * 2 / 5)
        ]
        .into()
    } else {
        row![
            text.grow(1).fill_height(),
            vertical_divider(),
            versions_panel(note, cx).width(PANEL).fill_height(),
        ]
        .element()
        .fill_height()
    };
    let mut view = col![toolbar(note, cx), divider()]
        .push_some(find_bar(note, cx))
        .push_some(warning(note, cx))
        .push(content.grow(1))
        .push_some(references(note, cx))
        .push(divider())
        .push(status(note, cx))
        .element()
        .shortcut(Shortcut::ctrl('s'), Message::Keep)
        .shortcut(Shortcut::ctrl('f'), Message::Find(false))
        .shortcut(Shortcut::ctrl('h'), Message::Find(true))
        .shortcut(SHOW_VERSIONS, Message::ShowVersions(!note.panel));
    if note.look.is_none() {
        view = view
            .shortcut(TICK, Message::Tick)
            .shortcut(OPEN_LINK, Message::Link(LinkMessage::OpenAtCaret));
        for (digit, level) in [('1', 1), ('2', 2), ('3', 3)] {
            view = view.shortcut(Shortcut::ctrl(digit), Message::Make(Kind::Heading(level)));
        }
    }
    if note.search.open {
        view = view
            .shortcut(Shortcut::key(Key::Escape), Message::CloseFind)
            .shortcut(Shortcut::key(Key::F(3)), Message::Next(Find::Next))
            .shortcut(
                Shortcut::key(Key::F(3)).with_shift(),
                Message::Next(Find::Previous),
            );
    } else if note.look.is_some() {
        view = view.shortcut(Shortcut::key(Key::Escape), Message::BackToNow);
    } else if note.panel {
        view = view.shortcut(Shortcut::key(Key::Escape), Message::ShowVersions(false));
    }
    view
}

/// `Überschrift (Strg+1)`.
fn hint(label: &str, shortcut: Shortcut, cx: &Cx) -> String {
    format!("{label} ({})", shortcut.label(cx.locale))
}

fn toolbar(note: &Note, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let writing = note.look.is_none();
    let headings = move || {
        let mut menu = Menu::new();
        for (level, name, digit) in [
            (1, t.make_title(), '1'),
            (2, t.make_heading(), '2'),
            (3, t.make_subheading(), '3'),
        ] {
            menu = menu
                .item(name, Message::Make(Kind::Heading(level)))
                .shortcut(Shortcut::ctrl(digit));
        }
        menu.separator()
            .item(t.make_quote(), Message::Make(Kind::Quote))
            .item(t.make_numbers(), Message::Make(Kind::Numbered(1)))
    };
    row![
        button(t.make_structure())
            .quiet()
            .enabled(writing)
            .menu(headings),
        button(t.make_item())
            .quiet()
            .icon("list-view")
            .enabled(writing)
            .on_press(Message::Make(Kind::Item)),
        button(t.make_task())
            .quiet()
            .icon("check")
            .enabled(writing)
            .on_press(Message::Tick)
            .tooltip(hint(t.make_task_hint(), TICK, cx)),
        spacer(),
        icon_button("discovery", t.find())
            .selected(note.search.open)
            .on_press(if note.search.open {
                Message::CloseFind
            } else {
                Message::Find(false)
            })
            .tooltip(hint(t.find(), Shortcut::ctrl('f'), cx)),
        button(t.versions())
            .quiet()
            .icon("version")
            .selected(note.panel)
            .on_press(Message::ShowVersions(!note.panel))
            .tooltip(hint(t.versions_hint(), SHOW_VERSIONS, cx)),
    ]
    .gap(4)
    .padding_xy(8, 4)
    .background(Tone::Plane)
}

fn find_bar(note: &Note, cx: &Cx) -> Option<Element<Message>> {
    let search = &note.search;
    if !search.open {
        return None;
    }
    let t = Texts::new(cx.locale);
    let found = match search.at {
        _ if search.query.is_empty() => String::new(),
        None if search.replaced => String::new(),
        None => t.finder_nothing().into(),
        Some((at, count)) => t.finder_position(at as i64 + 1, count as i64),
    };
    let missing = search.at.is_none() && !search.query.is_empty() && !search.replaced;
    let has_match = search.at.is_some();
    let field = (cx.width - 280).clamp(120, 300);
    let first = row![
        text_field(search.query.as_str())
            .icon("discovery")
            .label(t.find())
            .placeholder(t.find())
            .problem(missing)
            .on_input(Message::Query)
            .on_submit(Message::Next(Find::Next))
            .width(field)
            .id("query"),
        text(found)
            .role(TextRole::Small)
            .secondary()
            .tabular()
            .min_width(72),
        icon_button("chevron-up", t.finder_previous())
            .enabled(has_match)
            .on_press(Message::Next(Find::Previous)),
        icon_button("chevron-down", t.finder_next())
            .enabled(has_match)
            .on_press(Message::Next(Find::Next)),
        spacer(),
        button(t.finder_replace())
            .quiet()
            .selected(search.replacing)
            .on_press(Message::Find(true)),
        icon_button("close", t.finder_close()).on_press(Message::CloseFind),
    ]
    .gap(4);
    let second = search.replacing.then(|| {
        row![
            text_field(search.by.as_str())
                .icon("edit")
                .label(t.finder_by())
                .placeholder(t.finder_by())
                .on_input(Message::By)
                .on_submit(Message::ReplaceOne)
                .width(field),
            button(t.finder_replace_one())
                .enabled(has_match)
                .on_press(Message::ReplaceOne),
            button(t.finder_replace_all())
                .enabled(has_match)
                .on_press(Message::ReplaceAll),
        ]
        .gap(4)
    });
    Some(
        col![first]
            .push_some(second)
            .gap(4)
            .padding_xy(8, 4)
            .background(Tone::Plane)
            .key("find"),
    )
}

/// Something the user has to know about the text.
fn warning(note: &Note, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    let line = |sentence: String| {
        row![
            icon("warning").tone(Tone::Warning),
            text(sentence).wrap().element().grow(1),
        ]
        .gap(8)
    };
    let line = if note.gone {
        line(t.warning_gone().into())
    } else if note.saved.info.recovery {
        line(t.warning_recovery().into())
    } else if note.conflict.is_some() {
        line(t.warning_conflict().into())
            .push(button(t.conflict_theirs()).on_press(Message::TakeTheirs))
            .push(
                button(t.conflict_mine())
                    .primary()
                    .on_press(Message::KeepMine),
            )
    } else {
        let problem = note.problem.as_ref()?;
        line(t.warning_unsaved(problem.explain(cx.locale)))
            .push(button(t.try_again()).on_press(Message::Keep))
    };
    Some(col![line.padding_xy(16, 8), divider()].key("warning"))
}

fn current(note: &Note, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let title = (!note.is_named_by_text()).then(|| {
        text_field(note.name.as_str())
            .role(TextRole::Title)
            .bare()
            .label(t.name())
            .placeholder(t.name())
            .on_input(Message::Name)
            .on_submit(Message::NameDone)
            .grow(1)
    });
    let above = if title.is_some() { 8 } else { 24 };
    let content = editor(&note.buffer)
        .margins(SIDE, above)
        .line_width(LINE)
        .label(t.text())
        .placeholder(t.text_empty())
        .styled(markup::styles)
        .search(if note.search.open {
            &note.search.query
        } else {
            ""
        })
        .on_change(Message::Edited)
        .on_sign(Message::TickAt)
        .units(note.links.revision, note.links.look(cx.locale))
        .on_unit(|at| Message::Link(LinkMessage::Press(at)))
        .on_select(Message::Link(LinkMessage::Moved))
        .id("text");
    col![]
        .push_some(title.map(in_line))
        .push(content.grow(1))
        .key("current")
}

/// Puts something where the lines of the text are.
fn in_line(content: Element<Message>) -> Element<Message> {
    row![content]
        .max_width(LINE + 2 * SIDE)
        .align(Align::Center)
        .fill_width()
        .padding_each(SIDE, 16, SIDE, 0)
}

fn old_version(note: &Note, look: &Look, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let version = note.versions.by_key(look.key);
    let heading = version
        .map(|version| t.look_title(version.number.into(), versions::when(version.info.time, cx)));
    let marks = if look.other.is_empty() {
        t.look_same()
    } else {
        t.look_marked()
    };
    let id = version.map(|version| version.info.id);
    let sentence = col![
        text(heading.unwrap_or_default()).role(TextRole::Strong),
        text(marks).role(TextRole::Small).secondary().wrap(),
    ];
    let buttons = id.map(|id| {
        row![
            button(t.look_branch())
                .icon("branch")
                .on_press(Message::AskBranch(Some(id))),
            button(t.look_restore())
                .icon("restore")
                .primary()
                .on_press(Message::Restore(id)),
        ]
        .gap(8)
    });
    let close = icon_button("close", t.look_back()).on_press(Message::BackToNow);
    let first = row![
        icon("version").tone(Tone::AccentText),
        sentence.element().grow(1),
    ]
    .gap(8);
    let panel = if cx.width < NARROW { 0 } else { PANEL };
    let bar = if cx.width - panel < 680 {
        // The buttons get a line of their own.
        col![first.push(close)].push_some(buttons).gap(8)
    } else {
        col![first.push_some(buttons).push(close)]
    };
    let bar = bar.padding_xy(16, 8).background(Tone::AccentPlane);
    let content = match &look.text {
        None => col![spacer(), working().label(t.opening()), spacer()].padding(48),
        Some(Err(problem)) => empty_state("warning", t.closed_title())
            .hint(problem.explain(cx.locale))
            .into(),
        Some(Ok(buffer)) => {
            let other = look.other.clone();
            editor(buffer)
                .margins(SIDE, 16)
                .line_width(LINE)
                .label(t.look_text())
                .read_only(true)
                .styled(move |line| {
                    let mut marks = markup::styles(line);
                    if other.iter().any(|other| *other == line) {
                        for mark in &mut marks {
                            mark.tone = Some(Tone::AccentText);
                        }
                        if marks.is_empty() {
                            marks.push(Mark {
                                range: 0..line.len(),
                                role: None,
                                tone: Some(Tone::AccentText),
                                sign: None,
                            });
                        }
                    }
                    marks
                })
                .key(look.key)
        }
    };
    col![bar, content.grow(1)].key("old")
}

fn versions_panel(note: &Note, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let versions = &note.versions;
    let selected = note.look.as_ref().map(|look| look.key);
    let shown = selected.or_else(|| versions.current().map(|version| version.key()));
    let history = versions.history();
    let at = history.iter().position(|v| Some(v.key()) == shown);
    let slider = (history.len() > 1).then(|| {
        let last = history.len() - 1;
        let place = at.unwrap_or(last);
        let label = |index: usize| {
            let number = history[index].number.into();
            text(t.version_short(number))
                .role(TextRole::Small)
                .secondary()
        };
        row![
            label(0),
            slider(place as f32, 0.0, last as f32)
                .step(1.0)
                .label(t.slider())
                .on_change(|value| Message::Slide((value + 0.5) as usize))
                .grow(1),
            label(last),
        ]
        .gap(8)
        .padding_each(12, 4, 12, 4)
    });
    let mut names: Vec<String> = versions.branches.clone();
    // Where every object begins.
    names.sort_by_key(|name| name != MAIN);
    let branch = names.iter().position(|name| *name == versions.branch);
    let branches = (names.len() > 1).then(|| {
        let labels: Vec<String> = names
            .iter()
            .map(|name| branch_name(name, cx.locale))
            .collect();
        let names = names.clone();
        row![
            icon("branch").tone(Tone::TextSecondary).size(16),
            select(labels, branch)
                .on_select(move |index| Message::SwitchBranch(names[index].clone()))
                .grow(1),
        ]
        .gap(8)
        .padding_each(12, 0, 12, 8)
    });
    let heading = row![
        text(t.versions()).role(TextRole::Heading).element().grow(1),
        icon_button("branch", t.new_branch()).on_press(Message::AskBranch(None)),
        icon_button("close", t.versions_close()).on_press(Message::ShowVersions(false)),
    ]
    .gap(4)
    .padding_each(12, 8, 8, 4);
    let list: Element<Message> = if versions.list.is_empty() {
        col![working().label(t.opening())].padding(24)
    } else {
        versions
            .timeline(shown, cx)
            .label(t.versions())
            .on_select(Message::Look)
            .into()
    };
    col![heading]
        .push_some(branches)
        .push_some(slider)
        .push(divider())
        .push(list.grow(1))
        .background(Tone::Plane)
}

/// What mentions this note, with the sentence.
fn references(note: &Note, cx: &Cx) -> Option<Element<Message>> {
    let links = &note.links;
    if links.references.is_empty() || note.look.is_some() {
        return None;
    }
    let t = Texts::new(cx.locale);
    let rows: Vec<Element<Message>> = links
        .references
        .iter()
        .map(|reference| {
            let sentence = (!reference.sentence.is_empty()).then(|| {
                text(reference.sentence.as_str())
                    .role(TextRole::Small)
                    .secondary()
                    .element()
            });
            let lines = col![text(reference.name.as_str()).tone(Tone::AccentText)]
                .push_some(sentence)
                .element();
            let row = row![
                icon(synordel_appkit::glyph(&reference.kind)).two_tone(),
                lines.grow(1)
            ]
            .gap(8)
            .padding_xy(16, 4)
            .height(REFERENCE);
            let open = LinkMessage::Open(reference.id, reference.name.clone());
            pressable(row, t.link_open(&reference.name), Message::Link(open))
                .key(synordel_appkit::values::object_id(&reference.id).as_str())
        })
        .collect();
    let count = rows.len() as i32;
    let more = links.more.then(|| {
        text(t.link_more())
            .role(TextRole::Small)
            .secondary()
            .element()
            .padding_xy(16, 2)
    });
    let heading = text(t.link_mentioned())
        .role(TextRole::Strong)
        .element()
        .padding_each(16, 6, 16, 2);
    let list = scroll(col![].extend(rows).push_some(more))
        .element()
        .height(count.min(REFERENCES) * REFERENCE);
    Some(col![divider(), heading, list].key("references"))
}

/// What a key does with the link at the caret.
fn link_hint(note: &Note, cx: &Cx) -> Option<Element<Message>> {
    if note.look.is_some() {
        return None;
    }
    let t = Texts::new(cx.locale);
    let (link, granted) = note.links.at_caret(&note.buffer.read())?;
    let keys = OPEN_LINK.label(cx.locale);
    let sentence = match granted {
        true => t.link_hint(&keys, &link.name),
        false => t.link_hint_confirm(&keys, &link.name),
    };
    Some(text(sentence).role(TextRole::Small).secondary().element())
}

fn status(note: &Note, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let small = |content: String| text(content).role(TextRole::Small).secondary();
    let (all, part) = {
        let shown = match note.look.as_ref().and_then(|look| look.text.as_ref()) {
            Some(Ok(old)) => old,
            _ => &note.buffer,
        };
        let document = shown.read();
        let selected = document.selected_text();
        let part = (!selected.trim().is_empty()).then(|| Document::new(&selected).count());
        (document.count(), part)
    };
    let words = match part {
        Some((words, _)) => t.words_selected(words as i64, all.0 as i64),
        None => t.words(all.0 as i64),
    };
    let characters = part.map_or(all.1, |part| part.1);
    let info = &note.saved.info;
    let branch = (info.branch != MAIN && !info.branch.is_empty()).then(|| {
        row![
            icon("branch").tone(Tone::TextSecondary).size(16),
            small(branch_name(&info.branch, cx.locale)),
        ]
        .gap(4)
    });
    row![
        small(words).tabular(),
        small(t.characters(characters as i64)).tabular(),
        spacer(),
    ]
    .push_some(link_hint(note, cx))
    .push_some(branch)
    .gap(16)
    .padding_xy(16, 6)
    .background(Tone::Plane)
}

fn question(note: &Note, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    Some(match note.question.as_ref()? {
        Question::Branch(name, version) => {
            let from = note.versions.list.iter().find(|v| v.info.id == *version);
            let sentence = match from.filter(|_| *version != note.saved.info.head) {
                Some(version) => t.branch_from(version.number.into()),
                None => t.branch_here().into(),
            };
            dialog(t.new_branch())
                .icon("branch", Tone::AccentText)
                .text(sentence)
                .content(
                    text_field(name.as_str())
                        .label(t.branch_name())
                        .placeholder(t.branch_name())
                        .on_input(Message::BranchName)
                        .on_submit(Message::StartBranch)
                        .autofocus(),
                )
                .cancel(t.cancel(), Message::StayOpen)
                .confirm(t.branch_start(), Message::StartBranch)
                .confirm_enabled(!name.trim().is_empty())
                .into()
        }
        Question::Close => dialog(t.close_title())
            .icon("warning", Tone::Warning)
            .text(t.close_text())
            .cancel(t.close_stay(), Message::StayOpen)
            .confirm_danger(t.close_anyway(), Message::CloseAnyway)
            .into(),
    })
}
