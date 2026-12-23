//! The table of components and the area with one of them.

use synordel_appkit::contracts::components::components::{Info, State};
use synordel_appkit::contracts::manifest::Restart;
use synordel_appkit::state_badge;
use synordel_appkit::ui::*;
use synordel_i18n::Locale;

use super::{MANAGER, Message, Monitor, processor_share};
use crate::graph::{Access, Means};
use crate::model::{Component, HISTORY};
use crate::texts::Texts;

/// Width of the area with one component.
const DETAILS: i32 = 320;
const NARROW_DETAILS: i32 = 270;
/// Below this width the table leaves out what the other area shows as well.
const WIDE: i32 = 940;

/// More than this share of the limit is worth a look.
const NEARLY_FULL: f32 = 0.9;

pub(super) fn means_icon(means: Means) -> &'static str {
    match means {
        Means::Service => "component",
        Means::Authority => "capability",
        Means::Device => "cpu",
        Means::Document => "object",
        Means::Data => "storage",
        Means::Unknown => "capability",
    }
}

/// What a component uses, for its limit.
fn memory_text(info: &Info, locale: Locale) -> alloc::string::String {
    let t = Texts::new(locale);
    let used = locale.memory(info.memory);
    match info.memory_limit {
        0 => t.detail_no_limit(used),
        limit => t.detail_limit(used, locale.memory(limit)),
    }
}

const RESTART: Shortcut = Shortcut::ctrl('r');
const END: Shortcut = Shortcut::ctrl('e');

fn with_keys(hint: &str, keys: Shortcut, locale: Locale) -> alloc::string::String {
    alloc::format!("{hint} ({})", keys.label(locale))
}

/// Buttons that act on a component.
fn controls(component: &Component, is_busy: bool, locale: Locale) -> Element<Message> {
    let t = Texts::new(locale);
    let info = &component.info;
    let own = info.id == MANAGER;
    let runs = !matches!(info.state, State::Stopped | State::Failed);
    row![
        button(t.action_restart())
            .icon("restart")
            .enabled(!own && !is_busy && (runs || !info.application))
            .on_press(Message::Restart(info.id.clone()))
            .tooltip(with_keys(t.action_restart_hint(), RESTART, locale))
            .shortcut(RESTART, Message::Restart(info.id.clone())),
        button(t.action_end())
            .icon("stop")
            .danger()
            .enabled(!own && !is_busy && runs)
            .on_press(Message::End(info.id.clone()))
            .tooltip(with_keys(t.action_end_hint(), END, locale))
            .shortcut(END, Message::End(info.id.clone())),
    ]
    .gap(8)
    .into()
}

impl Monitor {
    pub(super) fn view_components(&self, cx: &Cx) -> Element<Message> {
        let details = scroll(self.view_details(cx)).element();
        split(self.view_table(cx), details.background(Tone::Plane))
            .initial_end(if cx.width < 820 {
                NARROW_DETAILS
            } else {
                DETAILS
            })
            .least(420, 240)
            .into()
    }

    fn view_table(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let locale = cx.locale;
        let wide = cx.width >= WIDE;
        let mut columns = alloc::vec![
            Column::new(t.column_name()).sortable(),
            Column::new(t.column_state())
                .width(if wide { 136 } else { 118 })
                .sortable(),
            Column::new(t.column_processor())
                .width(if wide { 148 } else { 96 })
                .right()
                .sortable(),
            Column::new(t.column_memory())
                .width(if wide { 100 } else { 88 })
                .right()
                .sortable(),
        ];
        if wide {
            columns.push(
                Column::new(t.column_restarts())
                    .width(100)
                    .right()
                    .sortable(),
            );
        }
        let rows = self.rows.clone();
        let cell = move |place: Row, column: usize| -> Element<Message> {
            let Some(component) = rows.get(place.index) else {
                return spacer();
            };
            let info = &component.info;
            match column {
                0 => row![
                    icon(&info.icon).two_tone(),
                    text(info.label.as_str()).element().grow(1),
                ]
                .gap(8)
                .into(),
                1 => state_badge(info.state, locale).into(),
                2 => {
                    let share = text(processor_share(component.cpu.last(), locale))
                        .tabular()
                        .right()
                        .width(56);
                    let line = sparkline(component.cpu.values())
                        .capacity(HISTORY)
                        // Small loads stay small.
                        .max(component.cpu.values().iter().fold(10.0, |a, b| a.max(*b)))
                        .size(56, 18);
                    row![]
                        .push_some(wide.then_some(line))
                        .push(share)
                        .gap(8)
                        .into()
                }
                3 => text(locale.memory(info.memory)).tabular().into(),
                _ => {
                    let count = text(locale.number(info.restarts.into())).tabular();
                    let quiet = info.restarts == 0;
                    let tone = if quiet {
                        Tone::TextSecondary
                    } else {
                        Tone::Text
                    };
                    count.tone(tone).into()
                }
            }
        };
        let selected = self
            .rows
            .iter()
            .position(|c| Some(&c.info.id) == self.chosen.as_ref());
        let selection = selected.map_or(Selection::none(), Selection::single);
        let (rows, names) = (self.rows.clone(), self.rows.clone());
        table(columns, self.rows.len(), cell)
            .label(t.tab_components())
            .sorted(self.sort.0, self.sort.1)
            .on_sort(Message::Sort)
            .selection(&selection)
            .on_select(move |selection| {
                let row = selection.caret().and_then(|index| rows.get(index));
                Message::Choose(row.map(|component| component.info.id.clone()))
            })
            .on_activate(|_| Message::Show(super::Tab::Access))
            .names(move |index| names.get(index).map_or_default(|c| c.info.label.clone()))
            // Letters lead to a component at once.
            .autofocus()
    }

    fn view_details(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let locale = cx.locale;
        let chosen = self.chosen.as_ref().and_then(|id| self.model.component(id));
        let Some(component) = chosen else {
            return empty_state("component", t.detail_choose())
                .hint(t.detail_choose_hint())
                .into();
        };
        let info = &component.info;
        let heading = row![
            icon(&info.icon).size(24).two_tone(),
            col![
                text(info.label.as_str())
                    .role(TextRole::Heading)
                    .max_lines(2),
                text(info.id.as_str())
                    .role(TextRole::Mono)
                    .tone(Tone::TextSecondary),
            ]
            .element()
            .grow(1),
        ]
        .gap(12);
        // A sentence about the past is more important than one about always.
        let report = self.reports.get(&info.id).map(|(time, sentence)| {
            col![
                text(sentence.as_str()).wrap(),
                text(locale.relative(*time, cx.now))
                    .role(TextRole::Small)
                    .secondary(),
            ]
            .gap(4)
            .padding(12)
            .card()
        });
        let share = component.memory_share();
        let memory = col![row![
            text(t.column_memory())
                .tone(Tone::TextSecondary)
                .element()
                .grow(1),
            text(memory_text(info, locale)).tabular(),
        ],]
        .push_some(share.map(|share| {
            let full = share >= NEARLY_FULL;
            progress(share)
                .tone(if full { Tone::Warning } else { Tone::Accent })
                .label(t.column_memory())
        }))
        .gap(8);
        let highest = component
            .cpu
            .values()
            .iter()
            .fold(10.0f32, |a, b| a.max(*b));
        let texts = t;
        let points = component.cpu.values().len();
        let processor = col![
            row![
                text(t.column_processor())
                    .tone(Tone::TextSecondary)
                    .element()
                    .grow(1),
                text(processor_share(component.cpu.last(), locale)).tabular(),
            ],
            area_chart(component.cpu.values())
                .capacity(HISTORY)
                .max(highest)
                .name(t.column_processor())
                .format(move |value| processor_share(value, locale))
                .describe(move |index| ago(points, index, &texts))
                .height(84),
        ]
        .gap(4);
        let fact = |name: &str, value: alloc::string::String| -> [Element<Message>; 2] {
            [
                text(name).tone(Tone::TextSecondary).into(),
                text(value).tabular().right().into(),
            ]
        };
        let mut facts = alloc::vec::Vec::new();
        let per_second = t.metric_per_second(component.messages.last() as i64);
        facts.extend(fact(t.detail_messages(), per_second));
        facts.extend(fact(
            t.detail_threads(),
            locale.number(component.usage.threads.into()),
        ));
        facts.extend(fact(
            t.detail_instances(),
            locale.number(info.instances.into()),
        ));
        facts.extend(fact(
            t.detail_restarts(),
            locale.number(info.restarts.into()),
        ));
        let life = match self.spec(&info.id) {
            _ if info.id == MANAGER => Some(t.detail_own()),
            Some(spec) if spec.application => Some(t.detail_declared_application()),
            Some(spec) if spec.restart == Restart::Always => Some(t.detail_declared_restart()),
            Some(_) => Some(t.detail_declared_demand()),
            None => None,
        };
        col![
            heading,
            state_badge(info.state, locale).align(Align::Start),
            controls(component, self.busy.contains(&info.id), locale),
        ]
        .push_some(report)
        .push(memory)
        .push(processor)
        .push(grid([Track::Share(1), Track::Auto], facts).gaps(12, 6))
        .push_some(life.map(|life| text(life).role(TextRole::Small).secondary().wrap()))
        .push(divider())
        .push(self.view_permissions(&info.id, cx))
        .gap(16)
        .padding(16)
    }

    /// What a component may access, in plain words.
    fn view_permissions(&self, id: &str, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let accesses = self.around(id).accesses;
        let line = |access: &Access| -> Element<Message> {
            row![
                icon(means_icon(access.means)).tone(Tone::TextSecondary),
                text(access.sentence.as_str()).wrap().element().grow(1),
            ]
            .gap(8)
            .align_items(Align::Start)
            .into()
        };
        let list: alloc::vec::Vec<_> = accesses.iter().map(line).collect();
        let content = if list.is_empty() {
            text(t.detail_may_nothing()).secondary().element()
        } else {
            column(list).gap(6).into()
        };
        let heading = row![
            text(t.detail_may())
                .role(TextRole::Strong)
                .element()
                .grow(1),
            button(t.tab_access())
                .quiet()
                .compact()
                .icon("relation")
                .on_press(Message::Show(super::Tab::Access)),
        ];
        col![heading, content].gap(8).into()
    }
}

/// Age of a value in a history that has one for each second.
pub(super) fn ago(count: usize, index: usize, t: &Texts) -> alloc::string::String {
    match count.saturating_sub(index + 1) {
        0 => t.metric_now().into(),
        seconds => t.metric_seconds_ago(seconds as i64),
    }
}
