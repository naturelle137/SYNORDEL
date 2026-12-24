//! Processors, memory, messages and storage over the last minute.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::ui::*;
use synordel_i18n::Locale;

use super::components::ago;
use super::{Message, Monitor, Tab};
use crate::model::{HISTORY, PlaceKind, Series, Storage};
use crate::texts::Texts;

const CHART: i32 = 132;

fn percent(value: f32, locale: Locale) -> String {
    locale.percent(value as f64 / 100.0)
}

/// Used and saved bytes as shares of the whole store.
fn storage_shares(storage: &Storage) -> f32 {
    let stats = &storage.stats;
    stats.used as f32 / stats.capacity.max(1) as f32
}

impl Monitor {
    /// The four values that say at a glance how the system is doing.
    pub(super) fn view_metrics(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let (locale, model) = (cx.locale, &self.model);
        let system = &model.system;
        let metric = |name: &str, value: String, detail: String, chart: Element<Message>| {
            let content = row![
                col![
                    text(name).role(TextRole::Small).secondary(),
                    text(value).role(TextRole::Heading).tabular(),
                    text(detail).role(TextRole::Small).secondary(),
                ]
                .element()
                .grow(1),
                chart,
            ]
            .gap(12)
            .padding_xy(16, 10);
            pressable(content, name, Message::Show(Tab::Performance)).grow(1)
        };
        // On a narrow window the numbers are worth more than the lines.
        let side = if cx.width >= 900 { 72 } else { 40 };
        let spark = |series: &Series, max: Option<f32>| {
            let line = sparkline(series.values()).capacity(HISTORY);
            let line = match max {
                Some(max) => line.max(max),
                None => line,
            };
            line.size(side, 32)
        };
        let known = !model.is_empty();
        let or_unknown = |text: String| {
            if known {
                text
            } else {
                t.metric_unknown().into()
            }
        };
        let storage = model.storage.as_ref();
        let used = system.memory_total.saturating_sub(system.memory_free);
        let total = system.memory_total as f32;
        row![
            metric(
                t.metric_processors(),
                or_unknown(percent(model.busy.last(), locale)),
                t.metric_cores(system.processors.into()),
                spark(&model.busy, Some(100.0)),
            ),
            vertical_divider(),
            metric(
                t.metric_memory(),
                or_unknown(locale.memory(used)),
                t.metric_of(locale.memory(system.memory_total)),
                spark(&model.memory, Some(total)),
            ),
            vertical_divider(),
            metric(
                t.metric_messages(),
                or_unknown(t.metric_per_second(model.messages.last() as i64)),
                t.metric_between().into(),
                spark(&model.messages, None),
            ),
            vertical_divider(),
            metric(
                t.metric_storage(),
                storage.map_or(t.metric_unknown().into(), |s| locale.size(s.stats.used)),
                storage.map_or(String::new(), |s| t
                    .metric_of(locale.size(s.stats.capacity))),
                match storage {
                    Some(storage) => progress(storage_shares(storage))
                        .label(t.metric_storage())
                        .width(side),
                    None => spacer(),
                },
            ),
        ]
        .align_items(Align::Stretch)
        .height(76)
        .background(Tone::Plane)
    }

    pub(super) fn view_performance(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let (locale, model) = (cx.locale, &self.model);
        let system = &model.system;
        let card = |title: &str, value: String, content: Element<Message>| {
            col![
                row![
                    text(title).tone(Tone::TextSecondary).element().grow(1),
                    text(value).role(TextRole::Title).tabular(),
                ]
                .align_items(Align::Baseline),
                content,
            ]
            .gap(8)
            .padding(16)
            .card()
        };
        let chart = |series: &Series, name: &str| {
            let points = series.values().len();
            area_chart(series.values())
                .capacity(HISTORY)
                .name(name)
                .describe(move |index| ago(points, index, &t))
        };
        let used = system.memory_total.saturating_sub(system.memory_free);
        let main = tile_grid(
            340,
            [
                card(
                    t.metric_processors(),
                    percent(model.busy.last(), locale),
                    chart(&model.busy, t.metric_processors())
                        .max(100.0)
                        .format(move |value| percent(value, locale))
                        .height(CHART),
                ),
                card(
                    t.metric_memory(),
                    locale.memory(used),
                    chart(&model.memory, t.metric_memory())
                        .max(system.memory_total as f32)
                        .format(move |value| locale.memory(value as u64))
                        .height(CHART),
                ),
                card(
                    t.metric_messages(),
                    t.metric_per_second(model.messages.last() as i64),
                    chart(&model.messages, t.metric_messages())
                        .format(move |value| locale.number(value as i64))
                        .height(CHART),
                ),
                card(
                    t.metric_storage(),
                    match &model.storage {
                        Some(storage) => locale.size(storage.stats.used),
                        None => t.metric_unknown().into(),
                    },
                    self.view_storage(cx).height(CHART),
                ),
            ],
        )
        .gap(16);
        let core = |(index, series): (usize, &Series)| -> Element<Message> {
            col![
                row![
                    text(t.metric_core(index as i64 + 1))
                        .role(TextRole::Small)
                        .secondary()
                        .element()
                        .grow(1),
                    text(percent(series.last(), locale))
                        .role(TextRole::Small)
                        .tabular(),
                ],
                sparkline(series.values())
                    .capacity(HISTORY)
                    .max(100.0)
                    .height(32),
            ]
            .gap(4)
            .padding_xy(12, 8)
            .card()
        };
        let cores: Vec<_> = model.processors.iter().enumerate().map(core).collect();
        scroll(col![main, tile_grid(140, cores).gap(8)].gap(16).padding(16)).into()
    }

    fn view_storage(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let locale = cx.locale;
        let Some(storage) = &self.model.storage else {
            return text(t.storage_away()).secondary().wrap().into();
        };
        let stats = &storage.stats;
        let share = storage_shares(storage);
        let line = |name: &str, value: String| -> [Element<Message>; 2] {
            [
                text(name).tone(Tone::TextSecondary).into(),
                text(value).tabular().right().into(),
            ]
        };
        let mut lines = Vec::new();
        let used = format!(
            "{} {}",
            locale.percent(share.into()),
            t.metric_of(locale.size(stats.capacity))
        );
        lines.extend(line(t.storage_used(), used));
        lines.extend(line(t.storage_saved(), locale.size(stats.deduplicated)));
        lines.extend(line(
            t.storage_objects(),
            locale.number(stats.objects as i64),
        ));
        lines.extend(line(
            t.storage_versions(),
            locale.number(stats.versions as i64),
        ));
        let warning = (storage.medium == Some(PlaceKind::Memory)).then(|| {
            row![
                icon("warning").tone(Tone::Warning),
                text(t.storage_memory_only())
                    .role(TextRole::Small)
                    .max_lines(2)
                    .element()
                    .grow(1),
            ]
            .gap(8)
        });
        let tone = if share >= 0.9 {
            Tone::Warning
        } else {
            Tone::Accent
        };
        col![progress(share).tone(tone).label(t.metric_storage())]
            .push_some(warning)
            .push(grid([Track::Share(1), Track::Auto], lines).gaps(12, 4))
            .gap(10)
            .into()
    }
}
