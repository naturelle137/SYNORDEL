//! The pages: groups of settings, the history, the system.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;

use synordel_appkit::Explain;
use synordel_appkit::contracts::audio;
use synordel_appkit::contracts::common::{Origin, Value};
use synordel_appkit::contracts::network::network_status::Link;
use synordel_appkit::contracts::network::time_sync::Source;
use synordel_appkit::contracts::settings::settings::{Group, Setting};
use synordel_appkit::contracts::storage::object_store::{Health, Place};
use synordel_appkit::contracts::update::update::{Phase, Problem, Support};
use synordel_appkit::ui::gfx::brand;
use synordel_appkit::ui::*;

use crate::app::{Configuration, Message, PAGES, Page, value_text};
use crate::licences::{FONTS, OWN, SOFTWARE, Work};
use crate::texts::Texts;

const SIDEBAR: i32 = 208;
/// Widest content; longer lines are hard to read.
const CONTENT: i32 = 620;
/// Below this width a control stands under its description.
const SIDE_BY_SIDE: i32 = 720;
const CONTROL: i32 = 260;

pub fn view(app: &Configuration, cx: &Cx) -> Element<Message> {
    let page: Element<Message> = match app.page {
        Page::Group(group) => match &app.settings {
            None => waiting(cx),
            Some(_) if group == Group::Sound => sound(app, cx),
            Some(_) => settings(app, group, cx),
        },
        Page::History => history(app, cx),
        Page::About => about(app, cx),
    };
    let content = row![
        sidebar(app, cx).width(SIDEBAR).fill_height(),
        vertical_divider(),
        page.grow(1).fill_height(),
    ];
    let mut view = col![content.grow(1)]
        .push_some(app.connections.notice(cx.locale))
        .element();
    for (page, digit) in PAGES
        .into_iter()
        .zip(['1', '2', '3', '4', '5', '6', '7', '8', '9'])
    {
        view = view.shortcut(Shortcut::ctrl(digit), Message::Show(page));
    }
    stack![view].push_some(reading(app, cx)).into()
}

fn waiting(cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    col![spacer(), working().label(t.waiting()), spacer()].padding(48)
}

fn name(page: Page, t: &Texts) -> (&'static str, &'static str) {
    match page {
        Page::Group(Group::General) => ("language", t.page_general()),
        Page::Group(Group::Appearance) => ("view", t.page_appearance()),
        Page::Group(Group::Input) => ("keyboard", t.page_input()),
        Page::Group(Group::Intelligence) => ("intelligence", t.page_intelligence()),
        Page::Group(Group::System) => ("clock", t.page_system()),
        Page::Group(Group::Sound) => ("sound", t.page_sound()),
        Page::Group(Group::Network) => ("network", t.page_network()),
        Page::History => ("version", t.page_history()),
        Page::About => ("info", t.page_about()),
    }
}

fn sidebar(app: &Configuration, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let names: Vec<_> = PAGES.iter().map(|page| name(*page, &t)).collect();
    let current = PAGES.iter().position(|page| *page == app.page).unwrap_or(0);
    let of_rows = names.clone();
    list(PAGES.len(), move |row| {
        let (glyph, name) = of_rows[row.index];
        row![icon(glyph).two_tone(), text(name)]
            .gap(12)
            .padding_xy(16, 0)
    })
    .row_height(36)
    .label(t.pages())
    .names(move |index| names[index].1.into())
    .selection(&Selection::single(current))
    .on_select(|selection| {
        Message::Show(PAGES[selection.caret().unwrap_or(0).min(PAGES.len() - 1)])
    })
    .id("pages")
    .padding_xy(0, 8)
    .background(Tone::Plane)
}

/// Heading, an explanation and the parts of a page.
fn page(
    title: &str,
    hint: &str,
    parts: impl IntoIterator<Item = Element<Message>>,
) -> Element<Message> {
    let heading = col![
        text(title).role(TextRole::Title),
        text(hint).secondary().wrap(),
    ]
    .gap(4);
    let content = col![heading].extend(parts).gap(24).max_width(CONTENT);
    scroll(col![content.align(Align::Start).fill_width()].padding_xy(24, 20)).into()
}

/// Changed in the system monitor.
const BLOCKED: &str = "network.blocked";
/// There is no model in this version, so a switch for it would do nothing.
const MODELS: &str = "intelligence.enabled";

fn settings(app: &Configuration, group: Group, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let all = app.settings.as_deref().cloned().unwrap_or_default();
    let shown = |setting: &Setting| {
        setting.group == group && setting.key != MODELS && setting.key != BLOCKED
    };
    let own: Vec<Setting> = all.into_iter().filter(shown).collect();
    let mut rows: Vec<Element<Message>> = Vec::new();
    for setting in &own {
        if !rows.is_empty() {
            rows.push(divider());
        }
        rows.push(line(app, setting, cx));
    }
    let list = (!rows.is_empty()).then(|| col![].extend(rows).gap(16).into());
    let (hint, more): (&str, Vec<Element<Message>>) = match group {
        Group::General => (t.hint_general(), Vec::new()),
        Group::Appearance => (t.hint_appearance(), Vec::new()),
        Group::Input => (t.hint_input(), Vec::from([attempt(app, cx)])),
        Group::Intelligence => (t.hint_intelligence(), intelligence(app, cx)),
        Group::System => (t.hint_system(), Vec::from([now(cx)])),
        // Has a page of its own, see `sound`.
        Group::Sound => (t.hint_sound(), Vec::new()),
        Group::Network => (t.hint_network(), connection(app, cx)),
    };
    let (_, title) = name(Page::Group(group), &t);
    page(title, hint, list.into_iter().chain(more))
}

/// One setting: what it is, and the control for its value.
fn line(app: &Configuration, setting: &Setting, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let wide = cx.width >= SIDE_BY_SIDE;
    let mut about = col![
        text(setting.label.as_str()).role(TextRole::Label),
        text(setting.description.as_str())
            .role(TextRole::Small)
            .secondary()
            .wrap(),
    ]
    .gap(2);
    if setting.value != setting.default {
        let default = value_text(setting, &setting.default, &t);
        let reset = Message::Set(setting.key.clone(), setting.default.clone());
        let link = rich_text([span(t.reset(default)).on_press(reset)]);
        about = about.push(link.role(TextRole::Small));
    }
    let control = control(app, setting, cx);
    let content = if wide {
        row![
            about.element().grow(1),
            row![spacer(), control].width(match setting.value {
                Value::Bool(_) => 64,
                _ => CONTROL,
            }),
        ]
        .gap(24)
        .into()
    } else {
        col![about, row![control, spacer()]].gap(8).element()
    };
    content.key(setting.key.as_str())
}

fn control(app: &Configuration, setting: &Setting, _: &Cx) -> Element<Message> {
    let key = setting.key.clone();
    match (&setting.value, setting.choices.as_slice()) {
        (Value::Bool(on), _) => toggle("", *on)
            .on_change(move |on| Message::Set(key.clone(), Value::Bool(on)))
            .tooltip(setting.label.as_str()),
        (value, []) => {
            let typed = app.typing.as_ref().filter(|(typing, _)| *typing == key);
            let known = match value {
                Value::Text(text) => text.clone(),
                _ => String::new(),
            };
            text_field(typed.map_or(known, |(_, text)| text.clone()))
                .label(setting.label.as_str())
                .on_input(move |text| Message::Type(key.clone(), text))
                .on_submit(Message::Typed)
                .width(CONTROL)
        }
        (value, choices) => {
            let current = choices.iter().position(|choice| choice.value == *value);
            let labels: Vec<String> = choices.iter().map(|choice| choice.label.clone()).collect();
            let values: Vec<Value> = choices.iter().map(|choice| choice.value.clone()).collect();
            let set = move |index: usize| Message::Set(key.clone(), values[index].clone());
            let short = labels
                .iter()
                .map(|label| label.chars().count())
                .sum::<usize>()
                <= 20;
            match current {
                // All of them at a glance, if there is room.
                Some(current) if choices.len() <= 3 && short => {
                    segmented(labels, current).on_select(set).into()
                }
                _ => select(labels, current).on_select(set).width(CONTROL),
            }
        }
    }
}

/// A place to feel layout and repetition.
fn attempt(app: &Configuration, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    col![
        text(t.attempt_title()).role(TextRole::Heading),
        text(t.attempt_hint())
            .role(TextRole::Small)
            .secondary()
            .wrap(),
        text_field(app.attempt.as_str())
            .label(t.attempt_title())
            .placeholder(t.attempt_place())
            .on_input(Message::Try),
    ]
    .gap(8)
    .into()
}

/// Loudness from the mixer, the system sounds with a way to hear them first.
fn sound(app: &Configuration, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let section = |title: &'static str, content: Element<Message>| -> Element<Message> {
        col![text(title).role(TextRole::Heading), content]
            .gap(12)
            .into()
    };
    let level = |label: String, percent: u32, on_change: Box<dyn Fn(u32) -> Message>| {
        let bar = slider(percent as f32, 0.0, 100.0)
            .step(1.0)
            .label(label.clone())
            .on_change(move |value| on_change(value as u32));
        let number = text(t.percent_value(percent.to_string()))
            .role(TextRole::Label)
            .tabular();
        let row: Element<Message> = row![
            text(label).element().grow(1),
            bar.width(220),
            row![spacer(), number].width(48),
        ]
        .gap(12)
        .into();
        row
    };
    let mut parts: Vec<Element<Message>> = Vec::new();
    match app.sound.as_deref() {
        None => parts.push(working().label(t.waiting()).into()),
        Some(sound) if !sound.state.device => {
            let none = row![
                icon("sound-off").tone(Tone::Warning),
                col![
                    text(t.sound_none()).role(TextRole::Label),
                    text(t.sound_none_text()).secondary().wrap(),
                ]
                .gap(2)
                .element()
                .grow(1),
            ]
            .align_items(Align::Start)
            .gap(12);
            parts.push(none.into());
        }
        Some(sound) => {
            let state = &sound.state;
            let all = level(
                t.sound_all().into(),
                state.volume,
                Box::new(Message::Volume),
            );
            let mute = toggle(t.sound_mute(), state.muted).on_change(Message::Muted);
            parts.push(col![all, mute].gap(12).into());
            let sources = state.sources.iter().map(|source| {
                let name = sound.labels.get(&source.component);
                let name = name.unwrap_or(&source.component).clone();
                let id = source.component.clone();
                let set = move |volume| Message::ComponentVolume(id.clone(), volume);
                level(name, source.volume, Box::new(set)).key(source.component.as_str())
            });
            let sources = col![].extend(sources).gap(12);
            parts.push(section(t.sound_programs(), sources.into()));
        }
    }
    let on = app.settings.as_deref().and_then(|all| {
        all.iter()
            .find(|setting| setting.key == "sound.system")
            .cloned()
    });
    if let Some(setting) = on {
        let heard = app.sound.as_deref().is_some_and(|s| s.state.device);
        let tries = [
            (t.sound_notice(), audio::Sound::Notice),
            (t.sound_refusal(), audio::Sound::Refusal),
            (t.sound_done(), audio::Sound::Done),
        ]
        .map(|(label, sound)| {
            button(label)
                .icon("play")
                .enabled(heard)
                .on_press(Message::Preview(sound))
                .into()
        });
        let tries = row![].extend(tries).gap(8).into();
        let silent = app.sound.as_deref().is_some_and(|s| s.state.muted);
        let mut content: Vec<Element<Message>> = Vec::from([line(app, &setting, cx), tries]);
        if silent {
            content.push(
                text(t.sound_is_muted())
                    .role(TextRole::Small)
                    .secondary()
                    .into(),
            );
        }
        parts.push(section(
            t.sound_system(),
            col![].extend(content).gap(12).into(),
        ));
    }
    let (_, title) = name(Page::Group(Group::Sound), &t);
    page(title, t.hint_sound(), parts)
}

/// Clock and date as the time zone makes them.
fn now(cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let date = format!("{}, {}", cx.locale.weekday(cx.now), cx.locale.date(cx.now));
    facts([
        (t.fact_date(), date),
        (t.fact_time(), cx.locale.time(cx.now)),
    ])
}

/// The state of the connection, where the time comes from, and what is sent.
fn connection(app: &Configuration, cx: &Cx) -> Vec<Element<Message>> {
    let t = Texts::new(cx.locale);
    let Some(link) = &app.link else {
        return Vec::from([working().label(t.waiting()).into()]);
    };
    let state = match link.link {
        Link::Missing => t.link_missing(),
        Link::Off => t.link_off(),
        Link::Down => t.link_down(),
        Link::Configuring => t.link_configuring(),
        Link::Online => t.link_online(),
    };
    let mut lines = Vec::from([(t.fact_state(), state.into())]);
    if link.link == Link::Online {
        let known = |text: &str| match text.is_empty() {
            true => String::from(t.value_empty()),
            false => text.into(),
        };
        lines.push((t.fact_address(), known(&link.address)));
        lines.push((t.fact_gateway(), known(&link.gateway)));
        lines.push((t.fact_name_server(), known(&link.name_server)));
    }
    if let Some(clock) = &app.clock {
        let source = match clock.source {
            Source::Machine => t.clock_machine().into(),
            Source::Network => t.clock_network(clock.server.as_str(), cx.locale.time(clock.synced)),
        };
        lines.push((t.fact_clock(), source));
    }
    let sent = col![
        text(t.sent_title()).role(TextRole::Heading),
        text(t.sent_text()).secondary().wrap(),
    ]
    .gap(8)
    .into();
    Vec::from([facts(lines), sent])
}

/// Labels and values below each other.
fn facts(lines: impl IntoIterator<Item = (&'static str, String)>) -> Element<Message> {
    let lines = lines.into_iter().map(|(label, value)| {
        row![
            text(label).secondary().width(168),
            text(value).wrap().selectable().element().grow(1),
        ]
        .align_items(Align::Start)
        .gap(16)
        .into()
    });
    col![].extend(lines).gap(8).into()
}

/// What thinks here, what may act, and what it has done.
fn intelligence(app: &Configuration, cx: &Cx) -> Vec<Element<Message>> {
    let t = Texts::new(cx.locale);
    let point = |glyph: &str, title: &'static str, sentence: &'static str| -> Element<Message> {
        row![
            icon(glyph).two_tone().size(24),
            col![
                text(title).role(TextRole::Label),
                text(sentence).role(TextRole::Small).secondary().wrap(),
            ]
            .gap(2)
            .element()
            .grow(1),
        ]
        .align_items(Align::Start)
        .gap(16)
        .into()
    };
    let points = col![
        point("intent", t.fact_rules(), t.fact_rules_text()),
        point("isolation", t.fact_local(), t.fact_local_text()),
        point("capability", t.fact_rights(), t.fact_rights_text()),
        point("undo", t.fact_undo(), t.fact_undo_text()),
    ]
    .gap(16)
    .into();
    // Whoever acts for the user, not the user's own hands.
    let entries = app.audit.iter().filter(|entry| {
        entry.origin == Origin::Agent || entry.origin == Origin::Application || !entry.allowed
    });
    let entries: Vec<Element<Message>> = entries
        .take(8)
        .map(|entry| {
            let (glyph, tone) = match entry.allowed {
                true if entry.undone => ("undo", Tone::TextSecondary),
                true => ("check", Tone::Success),
                false => ("lock", Tone::Warning),
            };
            row![
                icon(glyph).tone(tone),
                text(entry.summary.as_str()).wrap().element().grow(1),
                text(format!(
                    "{} · {}",
                    entry.holder,
                    cx.locale.relative(entry.time, cx.now)
                ))
                .role(TextRole::Small)
                .secondary(),
            ]
            .gap(12)
            .into()
        })
        .collect();
    let log: Element<Message> = if entries.is_empty() {
        text(t.log_empty()).secondary().wrap().into()
    } else {
        col![].extend(entries).gap(8).into()
    };
    let log = col![text(t.log_title()).role(TextRole::Heading), log]
        .gap(12)
        .into();
    Vec::from([points, log])
}

fn history(app: &Configuration, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let Some(past) = &app.past else {
        if !app.past_known {
            return waiting(cx);
        }
        return empty_state("version", t.history_empty())
            .hint(t.history_empty_hint())
            .element()
            .fill();
    };
    let shown = app.look.as_ref().map(|look| look.0);
    let current = past.versions.current().map(|version| version.key());
    let heading = col![
        text(t.page_history()).role(TextRole::Title),
        text(t.hint_history()).secondary().wrap(),
    ]
    .gap(4)
    .padding_each(24, 20, 24, 12);
    let timeline = past
        .versions
        .timeline(shown.or(current), cx)
        .label(t.page_history())
        .on_select(Message::Look)
        .grow(1);
    col![heading, divider(), timeline]
        .push_some(comparison(app, cx))
        .into()
}

/// What going back to the chosen version would change.
fn comparison(app: &Configuration, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    let (key, content) = app.look.as_ref()?;
    let past = app.past.as_ref()?;
    let version = past.versions.by_key(*key)?;
    let is_current = version.info.id == past.versions.head;
    let title = t.compare_title(version.number.into());
    let body: Element<Message> = match (content, app.changes()) {
        (Some(Err(problem)), _) => text(problem.explain(cx.locale)).wrap().into(),
        (_, None) => text(t.waiting()).secondary().into(),
        _ if is_current => text(t.compare_current()).secondary().wrap().into(),
        (_, Some(changes)) if changes.is_empty() => {
            text(t.compare_same()).secondary().wrap().into()
        }
        (_, Some(changes)) => {
            let lines = changes.iter().map(|(setting, then)| {
                row![
                    text(setting.label.as_str()).secondary().width(200),
                    text(value_text(setting, &setting.value, &t)),
                    icon("arrow-right").tone(Tone::TextSecondary),
                    text(value_text(setting, then, &t)).role(TextRole::Strong),
                ]
                .gap(8)
                .into()
            });
            col![].extend(lines).gap(4).into()
        }
    };
    let different = app.changes().is_some_and(|changes| !changes.is_empty());
    let head = row![
        text(title).role(TextRole::Heading).element().grow(1),
        button(t.compare_restore())
            .icon("restore")
            .primary()
            .enabled(different && !is_current)
            .on_press(Message::Restore(version.info.id)),
    ]
    .gap(8);
    Some(
        col![divider(), col![head, body].gap(8).padding_xy(24, 12)]
            .background(Tone::Plane)
            .key("comparison"),
    )
}

fn about(app: &Configuration, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let mark = custom(|cx| {
        let height = cx.size().h;
        cx.outline(&brand::MARK, 0, 0, height, cx.color(Tone::Accent));
    })
    .natural_size(50, 50)
    .label("Synordel")
    .shrink(false);
    let system = app.machine.system.as_ref();
    let version = system.map_or(synordel_appkit::VERSION.into(), |s| s.version.clone());
    let head = row![
        mark,
        col![
            text("Synordel").role(TextRole::Title),
            text(t.about_version(version)).secondary(),
        ],
    ]
    .gap(16);
    let mut software: Vec<(&'static str, String)> = Vec::new();
    let mut machine: Vec<(&'static str, String)> = Vec::new();
    if let Some(system) = system {
        software.push((
            t.fact_generation(),
            cx.locale.number(system.generation.into()),
        ));
        software.push((t.fact_commit(), system.commit.clone()));
        software.push((t.fact_uptime(), cx.locale.duration(system.uptime_ns)));
        let cores = t.fact_cores(system.processors.into());
        machine.push((
            t.fact_processor(),
            match processor() {
                Some(name) => format!("{name} · {cores}"),
                None => cores,
            },
        ));
        machine.push((
            t.fact_memory(),
            t.fact_of(
                cx.locale.memory(system.memory_free),
                cx.locale.memory(system.memory_total),
            ),
        ));
    }
    if let Some((stats, medium)) = &app.machine.storage {
        let free = stats.capacity.saturating_sub(stats.used);
        let place = match medium.place {
            Place::Disk if medium.health == Health::BadSector => {
                t.medium_bad_sector(medium.disk.as_str())
            }
            Place::Disk if medium.health == Health::ReadOnly => {
                t.medium_read_only(medium.disk.as_str())
            }
            Place::Disk if medium.disk.is_empty() => t.medium_present().into(),
            Place::Disk => medium.disk.clone(),
            Place::NoDisk => t.medium_no_disk().into(),
            Place::NoPartition => t.medium_no_partition().into(),
            Place::Foreign => t.medium_foreign().into(),
            Place::Newer => t.medium_newer().into(),
            Place::Damaged => t.medium_damaged().into(),
            Place::Failed => t.medium_failed().into(),
        };
        machine.push((
            t.fact_storage(),
            t.fact_of(cx.locale.size(free), cx.locale.size(stats.capacity)),
        ));
        machine.push((t.fact_medium(), place));
        machine.push((
            t.fact_objects(),
            t.fact_versions(stats.objects as i64, stats.versions as i64),
        ));
    }
    let part = |title: &'static str, content: Element<Message>| -> Element<Message> {
        col![text(title).role(TextRole::Heading), content]
            .gap(12)
            .into()
    };
    let work = |work: &'static Work| -> Element<Message> {
        let content = row![
            text(work.name).element().grow(1),
            text(work.licence).role(TextRole::Small).secondary(),
            icon("chevron-right").tone(Tone::TextSecondary),
        ]
        .gap(12)
        .padding_xy(12, 6);
        pressable(content, work.name, Message::Read(work.name, work.text))
    };
    let own = row![
        text(t.licence_own()).wrap().element().grow(1),
        button(t.licence_read()).on_press(Message::Read("Synordel · EUPL-1.2", OWN)),
    ]
    .gap(16);
    let mut parts = Vec::from([head.into()]);
    parts.push(part(t.about_update(), updates(app, cx)));
    if system.is_none() {
        parts.push(working().label(t.waiting()).into());
    } else {
        parts.push(part(t.about_system(), facts(software)));
        parts.push(part(t.about_machine(), facts(machine)));
    }
    parts.push(part(t.about_licence(), own.into()));
    parts.push(part(
        t.about_fonts(),
        col![].extend(FONTS.iter().map(work)).card(),
    ));
    parts.push(part(
        t.about_software(),
        col![
            text(t.about_software_hint()).secondary().wrap(),
            col![].extend(SOFTWARE.iter().map(work)).card(),
        ]
        .gap(12)
        .into(),
    ));
    let content = col![].extend(parts).gap(24).max_width(CONTENT);
    scroll(col![content.align(Align::Start).fill_width()].padding_xy(24, 20)).into()
}

/// What is installed, what could be, and the way there.
fn updates(app: &Configuration, cx: &Cx) -> Element<Message> {
    let t = Texts::new(cx.locale);
    let Some(state) = &app.update else {
        return working().label(t.waiting()).into();
    };
    let mut lines: Vec<Element<Message>> = Vec::new();
    let said = |line: &str| -> Element<Message> { text(line).wrap().into() };
    let installable = state
        .packages
        .iter()
        .find(|package| package.problem == Problem::None);
    match (state.support, state.phase) {
        (Support::NoKey, _) => lines.push(said(t.update_no_key())),
        (Support::NoSystemDisk, _) => lines.push(said(t.update_no_disk())),
        (Support::Ready, Phase::Installing) => {
            lines.push(said(t.update_installing()));
            let share = state.progress as f32 / 100.0;
            lines.push(progress(share).label(t.update_installing()).into());
            lines.push(
                text(t.update_percent(state.progress as i64))
                    .role(TextRole::Small)
                    .secondary()
                    .into(),
            );
        }
        (Support::Ready, Phase::Installed) => {
            let version = installable.map_or("", |package| package.version.as_str());
            lines.push(said(&t.update_installed(version)));
            let restart = button(t.update_restart())
                .primary()
                .on_press(Message::Restart);
            lines.push(row![restart, spacer()].into());
        }
        (Support::Ready, phase @ (Phase::Idle | Phase::Searching)) => {
            if let Some(package) = installable {
                lines.push(
                    text(t.update_available(package.version.as_str()))
                        .role(TextRole::Label)
                        .into(),
                );
                let notes = package.notes.iter().map(|note| {
                    row![text("·"), text(note.as_str()).wrap().element().grow(1)]
                        .gap(8)
                        .align_items(Align::Start)
                        .into()
                });
                lines.push(col![].extend(notes).gap(4).into());
                let install = button(t.update_install())
                    .primary()
                    .on_press(Message::Install(package.file.clone()));
                lines.push(row![install, spacer()].into());
            } else if phase == Phase::Searching {
                lines.push(working().label(t.update_searching()).into());
            } else if state.folder {
                lines.push(said(t.update_none()));
            } else {
                lines.push(said(t.update_no_folder()));
            }
            for package in &state.packages {
                let why = match package.problem {
                    Problem::None => continue,
                    Problem::Damaged => t.update_damaged(package.file.as_str()),
                    Problem::Signature => t.update_signature(package.file.as_str()),
                    Problem::Older => t.update_older(package.file.as_str()),
                    Problem::Unreadable => t.update_unreadable(package.file.as_str()),
                };
                lines.push(text(why).secondary().wrap().into());
            }
            if let Some(problem) = &app.update_problem {
                lines.push(text(problem.as_str()).wrap().into());
            }
            if phase == Phase::Idle {
                let search = button(t.update_search()).on_press(Message::Search);
                lines.push(row![search, spacer()].into());
            }
        }
    }
    col![].extend(lines).gap(12).into()
}

/// The processor's own name.
fn processor() -> Option<String> {
    let leaf = |number: u32| core::arch::x86_64::__cpuid(number);
    if leaf(0x8000_0000).eax < 0x8000_0004 {
        return None;
    }
    let mut bytes = Vec::new();
    for number in 0x8000_0002..=0x8000_0004u32 {
        let part = leaf(number);
        for register in [part.eax, part.ebx, part.ecx, part.edx] {
            bytes.extend(register.to_le_bytes());
        }
    }
    let name = String::from_utf8_lossy(&bytes);
    let words: Vec<&str> = name.trim_end_matches('\0').split_whitespace().collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The text of a licence, above everything.
fn reading(app: &Configuration, cx: &Cx) -> Option<Element<Message>> {
    let t = Texts::new(cx.locale);
    let (title, buffer) = app.reading.as_ref()?;
    let content = editor(buffer)
        .read_only(true)
        .role(TextRole::Mono)
        .margins(12, 8)
        .line_width(720)
        .label(*title)
        .height((cx.height - 220).clamp(120, 420))
        .border(Tone::Line)
        .id("licence");
    Some(
        dialog(*title)
            .width((cx.width - 80).min(700))
            .content(content)
            .cancel(t.close(), Message::CloseReading)
            .into(),
    )
}
