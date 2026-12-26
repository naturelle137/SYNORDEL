//! The side with everything about one object: preview, properties and tags,
//! versions, relations.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::{Origin, Value};
use synordel_appkit::contracts::storage::{ObjectInfo, Relation};
use synordel_appkit::ui::*;
use synordel_appkit::{MAIN, branch_name, glyph, kind_name, object_menu, values};
use synordel_objects_ui::markup;
use synordel_objects_ui::versions;

use super::center::is_membership;
use super::words::{is_guess, relation_name, relation_origin};
use crate::act::{Call, objects, property, text as text_argument};
use crate::library::{CONTEXT, is_container};
use crate::place::{Place, is_private, tags};
use crate::space::{Message, ObjectSpace, Preview, Purpose, TABS, Tab, explain};
use crate::texts::Texts;

pub fn view(space: &ObjectSpace, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let selected = space.selected();
    let content: Element<Message> = match space.subject() {
        Some(info) => one(space, &info, cx),
        None if selected.len() > 1 => {
            let size: u64 = selected.iter().map(|info| info.size).sum();
            let state = empty_state("object", t.selected(selected.len() as i64));
            state
                .hint(t.selected_hint(cx.locale.size(size)))
                .element()
                .fill()
        }
        None => empty_state("info", t.details_empty())
            .hint(t.details_empty_hint())
            .element()
            .fill(),
    };
    content.background(Tone::Plane)
}

fn one(space: &ObjectSpace, info: &Rc<ObjectInfo>, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let name: Element<Message> = match &space.name {
        Some(name) => text_field(name.as_str())
            .label(t.name())
            .on_input(Message::Name)
            .on_submit(Message::NameDone)
            .grow(1)
            .id("name"),
        None => {
            let name = text(info.name.as_str())
                .role(TextRole::Heading)
                .max_lines(2);
            let name = name.element().grow(1);
            match info.recovery {
                true => name,
                false => row![
                    name,
                    icon_button("edit", t.rename())
                        .compact()
                        .on_press(Message::Rename)
                        .tooltip(format!(
                            "{} ({})",
                            t.rename(),
                            Shortcut::key(Key::F(2)).label(cx.locale)
                        )),
                ]
                .gap(4)
                .grow(1),
            }
        }
    };
    let head = row![icon(glyph(&info.kind)).size(24).two_tone(), name]
        .gap(12)
        .padding_each(16, 12, 12, 8);
    let current = TABS.iter().position(|tab| *tab == space.tab).unwrap_or(0);
    let bar = tabs(
        [t.tab_overview(), t.tab_versions(), t.tab_relations()],
        current,
    )
    .on_select(|index| Message::Tab(TABS[index.min(TABS.len() - 1)]));
    let content = match space.tab {
        Tab::Overview => scroll(overview(space, info, cx)).element(),
        Tab::Versions => history(space, info, cx),
        Tab::Relations => relations(space, info, cx),
    };
    col![head, buttons(space, info, cx), bar, content.grow(1)].key(crate::space::subject_key(info))
}

fn buttons(space: &ObjectSpace, info: &Rc<ObjectInfo>, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let line = if info.recovery {
        let recover = Call::new("object.recover", [objects(&[info.id])]);
        return wrap([
            button(t.recover())
                .icon("restore")
                .primary()
                .on_press(Message::Do(recover))
                .into(),
            button(t.erase_more())
                .danger()
                .on_press(Message::AskErase(Vec::from([info.id])))
                .into(),
        ])
        .gap(8)
        .line_gap(8)
        .padding_each(16, 0, 16, 8);
    } else {
        let is_here = space.place == Place::In(info.id);
        let descriptors = space.descriptors.clone();
        let (kind, locale) = (info.kind.clone(), cx.locale);
        let more = move || {
            object_menu(&descriptors, &kind, locale, |action| {
                Message::Act(Rc::new(action.clone()))
            })
        };
        let open = (!is_here && info.kind != CONTEXT).then(|| {
            button(t.open())
                .icon("view")
                .on_press(Message::Open(info.id))
        });
        let export = Call::new(crate::act::EXPORT, [objects(&[info.id])]);
        let export = icon_button("export", t.export())
            .on_press(Message::Do(export))
            .tooltip(t.export());
        row![]
            .push_some(open)
            .push(button(t.actions()).menu(more))
            .push(export)
    };
    line.gap(8).padding_each(16, 0, 16, 8)
}

// ---- overview ------------------------------------------------------------------

fn section(title: &str, content: impl Into<Element<Message>>) -> Element<Message> {
    col![
        text(title)
            .role(TextRole::SmallLabel)
            .tone(Tone::TextSecondary),
        content.into(),
    ]
    .gap(8)
    .into()
}

fn overview(space: &ObjectSpace, info: &Rc<ObjectInfo>, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let mut parts: Vec<Element<Message>> = Vec::new();
    if is_container(&info.kind) {
        parts.push(contents(space, info, cx));
    } else if let Some((_, preview)) = &space.preview {
        parts.extend(show(preview, 168, cx));
    } else {
        parts.push(col![working()].padding(24));
    }
    if !info.recovery {
        parts.push(section(t.tags_title(), tag_editor(space, info, cx)));
    }
    parts.push(section(t.fact_title(), facts(space, info, cx)));
    if let Some(own) = own_properties(space, info, cx) {
        parts.push(own);
    }
    col![].extend(parts).gap(20).padding(16)
}

/// A look into the object, in a frame.
fn show(preview: &Preview, height: i32, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    Some(match preview {
        Preview::Nothing => return None,
        Preview::Problem(problem) => row![
            icon("warning").tone(Tone::Warning),
            text(explain(problem, cx.locale)).wrap().element().grow(1),
        ]
        .gap(8)
        .padding(12)
        .card(),
        Preview::Picture(decoded) => {
            let picture = image(&decoded.picture)
                .label(t.preview())
                .max_height(height);
            let damaged = (!decoded.is_complete()).then(|| {
                text(t.shown_damaged())
                    .role(TextRole::Small)
                    .tone(Tone::Warning)
                    .wrap()
            });
            let picture = row![picture]
                .justify(Justify::Center)
                .padding(1)
                .border(Tone::Line)
                .background(Tone::Canvas);
            col![picture].push_some(damaged).gap(4).into()
        }
        Preview::Text(buffer) if buffer.read().is_empty() => {
            row![text(t.shown_empty()).secondary()].padding(12).card()
        }
        Preview::Text(buffer) => editor(buffer)
            .read_only(true)
            .role(TextRole::Body)
            .margins(12, 8)
            .label(t.preview())
            .styled(small_styles)
            .height(height)
            .card(),
    })
}

/// The structure of a note in the size of a preview.
fn small_styles(line: &str) -> Vec<Mark> {
    let mut marks = markup::styles(line);
    for mark in &mut marks {
        if matches!(mark.role, Some(TextRole::Title | TextRole::Heading)) {
            mark.role = Some(TextRole::Strong);
        }
    }
    marks
}

/// The newest things in a collection.
fn contents(space: &ObjectSpace, info: &ObjectInfo, cx: &Cx) -> Element<Message> {
    const SHOWN: usize = 6;
    let t = Texts::new(cx.locale);
    let library = space.library.clone().unwrap_or_default();
    let all: Vec<_> = library.present(&info.id).cloned().collect();
    if all.is_empty() {
        return section(
            t.contents_title(),
            text(t.contents_empty()).secondary().wrap(),
        );
    }
    let rows = all.iter().take(SHOWN).map(|member| {
        pressable(
            row![
                icon(glyph(&member.kind)).two_tone(),
                text(member.name.as_str()).element().grow(1),
            ]
            .gap(8)
            .padding_xy(4, 4),
            member.name.as_str(),
            Message::Choose(member.id),
        )
    });
    let more = all.len().saturating_sub(SHOWN);
    let more = (more > 0).then(|| {
        text(t.and_more(more as i64))
            .role(TextRole::Small)
            .secondary()
    });
    section(t.contents_title(), col![].extend(rows).push_some(more))
}

fn tag_editor(space: &ObjectSpace, info: &ObjectInfo, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let chips = tags(info).into_iter().map(|tag| {
        let remove = Call::new(
            "object.untag",
            [objects(&[info.id]), text_argument("tag", &tag)],
        );
        row![
            text(tag.as_str()).role(TextRole::Small),
            icon_button("close", t.tags_remove(&tag))
                .compact()
                .on_press(Message::Do(remove)),
        ]
        .gap(2)
        .padding_each(8, 0, 0, 0)
        .card()
        .key(tag.as_str())
    });
    let chips: Vec<Element<Message>> = chips.collect();
    let field = text_field(space.tag.as_str())
        .icon("pin")
        .label(t.tags_new())
        .placeholder(t.tags_new())
        .on_input(Message::NewTag)
        .on_submit(Message::TagDone);
    let chips = (!chips.is_empty()).then(|| wrap(chips).gap(4).line_gap(4));
    col![].push_some(chips).push(field).gap(8).into()
}

fn fact(label: &str, value: impl Into<Element<Message>>) -> Element<Message> {
    row![text(label).secondary().width(96), value.into().grow(1),]
        .align_items(Align::Start)
        .gap(8)
        .into()
}

fn facts(space: &ObjectSpace, info: &ObjectInfo, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let line = |value: String| -> Element<Message> { text(value).wrap().into() };
    let library = space.library.clone().unwrap_or_default();
    let kind = kind_name(&info.kind, cx.locale);
    let mut lines = Vec::from([fact(t.fact_kind(), line(kind.into()))]);
    if !is_container(&info.kind) {
        lines.push(fact(t.fact_size(), line(cx.locale.size(info.size))));
    }
    lines.push(fact(
        t.fact_modified(),
        line(cx.locale.relative(info.modified, cx.now)),
    ));
    lines.push(fact(
        t.fact_created(),
        line(cx.locale.date_time(info.created)),
    ));
    if !is_container(&info.kind) {
        let mut versions = t.fact_versions(info.versions.into());
        if info.branch != MAIN && !info.branch.is_empty() {
            versions = format!("{versions} · {}", branch_name(&info.branch, cx.locale));
        }
        lines.push(fact(t.fact_history(), line(versions)));
    }
    let parents = library.parents(&info.id);
    if !parents.is_empty() {
        let mut spans: Vec<TextSpan<Message>> = Vec::new();
        for parent in &parents {
            if !spans.is_empty() {
                spans.push(span(", "));
            }
            spans.push(span(parent.name.as_str()).on_press(Message::Go(Place::In(parent.id))));
            // A context and a collection can have the same name.
            if parents.iter().filter(|p| p.name == parent.name).count() > 1 {
                spans.push(span(format!(" ({})", kind_name(&parent.kind, cx.locale))));
            }
        }
        lines.push(fact(t.fact_inside(), rich_text(spans)));
    }
    col![].extend(lines).gap(6).into()
}

/// Properties the user or an agent has set.
fn own_properties(space: &ObjectSpace, info: &ObjectInfo, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    let library = space.library.as_deref();
    let value_text = |value: &Value| match value {
        Value::Object(id) => library
            .and_then(|library| library.get(id))
            .map_or_else(|| values::show(value, cx.locale), |info| info.name.clone()),
        value => values::show(value, cx.locale),
    };
    let editing = space.editing.as_ref();
    let own = info.properties.iter().filter(|p| !is_private(&p.name));
    let lines = own.map(|own| {
        if let Some(editing) = editing.filter(|editing| editing.name == own.name) {
            return col![
                text(own.name.as_str()).role(TextRole::Small).secondary(),
                text_field(editing.text.as_str())
                    .label(own.name.as_str())
                    .problem(editing.problem)
                    .on_input(Message::EditText)
                    .on_submit(Message::EditDone)
                    .id("property"),
                text(t.property_hint())
                    .role(TextRole::Small)
                    .secondary()
                    .wrap(),
            ]
            .gap(4)
            .key(own.name.as_str());
        }
        let editable = !info.recovery && !matches!(own.value, Value::Object(_) | Value::Bytes(_));
        let remove = Call::new(
            "object.set_property",
            [
                objects(&[info.id]),
                text_argument("property", &own.name),
                property("value", Value::None),
            ],
        );
        let line = row![
            text(own.name.as_str()).secondary().width(96),
            text(value_text(&own.value)).wrap().element().grow(1),
        ]
        .push_some(editable.then(|| {
            icon_button("edit", t.property_edit(&own.name))
                .compact()
                .on_press(Message::Edit(own.name.clone()))
        }))
        .push_some((!info.recovery).then(|| {
            icon_button("close", t.property_remove(&own.name))
                .compact()
                .on_press(Message::Do(remove))
        }))
        .gap(4);
        line.key(own.name.as_str())
    });
    let lines: Vec<Element<Message>> = lines.collect();
    if lines.is_empty() && info.recovery {
        return None;
    }
    let mut actions = space.descriptors.iter();
    let add = actions.find(|action| action.id == "object.set_property");
    let add = add.filter(|_| !info.recovery).map(|action| {
        button(t.property_new())
            .icon("plus")
            .quiet()
            .compact()
            .on_press(Message::Act(Rc::new(action.clone())))
            .align(Align::Start)
    });
    Some(section(
        t.property_title(),
        col![].extend(lines).push_some(add).gap(6),
    ))
}

// ---- versions ------------------------------------------------------------------

fn history(space: &ObjectSpace, info: &Rc<ObjectInfo>, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    if is_container(&info.kind) {
        return empty_state("version", t.versions_none())
            .hint(t.versions_none_hint())
            .element()
            .fill();
    }
    let Some((_, versions)) = &space.versions else {
        return col![working()].padding(24);
    };
    let shown = space.version.as_ref().map(|(key, _)| *key);
    let current = versions.current().map(|version| version.key());
    let timeline = versions
        .timeline(shown.or(current), cx)
        .label(t.tab_versions())
        .on_select(Message::Version);
    let chosen = shown.and_then(|key| versions.by_key(key));
    let foot: Element<Message> = match chosen {
        None => {
            let named = versions.branches.len() > 1;
            let sentence = if named {
                t.versions_branches()
            } else {
                t.versions_hint()
            };
            text(sentence)
                .role(TextRole::Small)
                .secondary()
                .wrap()
                .padding_xy(16, 12)
        }
        Some(version) => {
            let bytes = Value::Bytes(version.info.id.hash.bytes.to_vec());
            let arguments = [objects(&[info.id]), property("version", bytes)];
            let content = match &space.version {
                Some((_, Some(preview))) => show(preview, 176, cx),
                _ => Some(col![working()].padding(24)),
            };
            let title =
                t.version_title(version.number.into(), versions::when(version.info.time, cx));
            let act = if version.in_history {
                button(t.version_restore())
                    .icon("restore")
                    .primary()
                    .enabled(!info.recovery)
                    .on_press(Message::Do(Call::new("object.restore_version", arguments)))
            } else {
                // It belongs to another branch: that one can become active.
                let name = version.info.branch.clone();
                let switch = [objects(&[info.id]), text_argument("name", &name)];
                button(t.version_switch(branch_name(&name, cx.locale)))
                    .icon("branch")
                    .primary()
                    .enabled(!info.recovery && versions.branches.contains(&name))
                    .on_press(Message::Do(Call::new("object.switch_branch", switch)))
            };
            let branch = icon_button("branch", t.version_branch())
                .enabled(!info.recovery)
                .on_press(Message::StartBranch(version.info.id))
                .tooltip(t.version_branch());
            col![text(title).role(TextRole::Label)]
                .push_some(content)
                .push(row![act, spacer(), branch].gap(8))
                .gap(8)
                .padding(12)
        }
    };
    col![timeline.grow(1), divider(), foot].into()
}

// ---- relations -----------------------------------------------------------------

fn relations(space: &ObjectSpace, info: &Rc<ObjectInfo>, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let Some(all) = space.relations.get(&info.id) else {
        return col![working()].padding(24);
    };
    let library = space.library.clone().unwrap_or_default();
    let line = |relation: &Relation| -> Option<Element<Message>> {
        let other = match relation.source == info.id {
            true => relation.target,
            false => relation.source,
        };
        let other = library.get(&other).filter(|other| !other.recovery)?;
        let mut about = relation_name(relation, info.id, cx.locale);
        if !is_membership(relation) {
            about = format!("{about} · {}", relation_origin(relation, cx.locale));
        }
        let guess = is_guess(relation).then(|| {
            icon(if relation.origin == Origin::Agent {
                "agent"
            } else {
                "discovery"
            })
            .tone(Tone::Warning)
            .tooltip(t.relation_guess())
        });
        let go = match is_container(&other.kind) {
            true => Message::Go(Place::In(other.id)),
            false => Message::Choose(other.id),
        };
        let name = pressable(
            row![
                icon(glyph(&other.kind)).two_tone(),
                col![
                    text(other.name.as_str()).role(TextRole::Label),
                    text(about).role(TextRole::Small).secondary(),
                ]
                .element()
                .grow(1),
            ]
            .push_some(guess)
            .gap(12)
            .padding_xy(8, 6),
            other.name.as_str(),
            go,
        );
        let remove = (!info.recovery).then(|| {
            icon_button("close", t.relation_remove(&other.name))
                .compact()
                .on_press(Message::Remove(relation.clone()))
                .tooltip(t.relation_remove(&other.name))
        });
        Some(row![name.grow(1)].push_some(remove).gap(4).into())
    };
    // The members of a collection are what the middle shows.
    let own = all.iter().filter(|r| !is_membership(r));
    let own: Vec<_> = own.filter_map(line).collect();
    let inside = all
        .iter()
        .filter(|r| is_membership(r) && r.target == info.id);
    let inside: Vec<_> = inside.filter_map(line).collect();
    let alone = own.is_empty();
    let own = match alone {
        true => text(t.relations_none()).secondary().wrap().padding_xy(8, 0),
        false => col![].extend(own).gap(2).into(),
    };
    let inside = match inside.is_empty() {
        true => text(t.relations_nowhere())
            .secondary()
            .wrap()
            .padding_xy(8, 0),
        false => col![].extend(inside).gap(2).into(),
    };
    let add = |label: &str, purpose: Purpose| {
        button(label)
            .icon("plus")
            .quiet()
            .compact()
            .on_press(Message::Pick(purpose))
            .align(Align::Start)
    };
    let present = !info.recovery;
    let relate = present.then(|| add(t.relation_new(), Purpose::Relate(info.id)));
    let gather = (present && info.kind != CONTEXT)
        .then(|| add(t.gather(), Purpose::Gather(Vec::from([info.id]))));
    let content = col![
        section(t.relations_own(), col![own].push_some(relate).gap(4)),
        section(t.relations_inside(), col![inside].push_some(gather).gap(4)),
        button(t.relations_graph())
            .icon("relation")
            .on_press(Message::ShowGraph(info.id))
            .align(Align::Start),
    ]
    .gap(20)
    .padding(12);
    scroll(content).into()
}
