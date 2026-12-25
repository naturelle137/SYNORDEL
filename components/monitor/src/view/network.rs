//! Who talks to whom over the network, and the user's hand on it.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::network::{ControlError, Protocol, Refusal, Target, Usage};
use synordel_appkit::ui::*;
use synordel_i18n::Locale;
use synordel_idl::CallError;

use super::{Message, Monitor};
use crate::source::{NetworkProblem, Traffic};
use crate::texts::Texts;

/// Width of the area with one component.
const DETAILS: i32 = 360;
const NARROW_DETAILS: i32 = 300;
/// Below this width the table leaves out the last contact.
const WIDE: i32 = 900;

fn address(target: &Target) -> String {
    let protocol = match target.protocol {
        Protocol::Tcp => "TCP",
        Protocol::Udp => "UDP",
    };
    alloc::format!("{}:{} {protocol}", target.host, target.port)
}

fn contact(last: i64, locale: Locale, now: i64) -> String {
    match last {
        0 => Texts::new(locale).net_never().into(),
        last => locale.relative(last, now),
    }
}

impl Monitor {
    pub(super) fn take_traffic(&mut self, traffic: Option<Rc<Traffic>>) {
        if let Some(traffic) = &traffic {
            let known = |id: &String| traffic.usage.iter().any(|u| u.component == *id);
            if !self.network_chosen.as_ref().is_some_and(known) {
                // The one that has talked, else the first.
                let talked = traffic.usage.iter().max_by_key(|u| u.last);
                self.network_chosen = talked.map(|u| u.component.clone());
            }
        }
        self.traffic = traffic;
    }

    pub(super) fn connection_ended(
        &mut self,
        result: Result<(), NetworkProblem>,
        cx: &Cx,
    ) -> Task<Message> {
        let t = Texts::new(cx.locale);
        let toast = match result {
            Ok(()) => Toast::new(t.net_ended()),
            Err(_) => Toast::problem(t.net_end_failed()),
        };
        Task::toast(toast)
    }

    pub(super) fn blocked(
        &mut self,
        id: &str,
        blocked: bool,
        result: Result<(), NetworkProblem>,
        cx: &Cx,
    ) -> Task<Message> {
        let t = Texts::new(cx.locale);
        let name = String::from(self.model.label(id));
        let toast = match result {
            Ok(()) if blocked => Toast::new(t.net_taken(&name)),
            Ok(()) => Toast::new(t.net_given(&name)),
            Err(CallError::Service(ControlError::Storage)) if blocked => {
                Toast::problem(t.net_unsaved())
            }
            Err(_) => Toast::problem(t.net_change_failed()),
        };
        Task::toast(toast)
    }

    pub(super) fn view_network(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let Some(traffic) = &self.traffic else {
            return empty_state("network", t.net_away()).into();
        };
        if traffic.usage.is_empty() {
            return empty_state("network", t.net_empty()).into();
        }
        let details = scroll(self.view_traffic_of(traffic, cx)).element();
        split(
            self.view_traffic(traffic, cx),
            details.background(Tone::Plane),
        )
        .initial_end(if cx.width < 820 {
            NARROW_DETAILS
        } else {
            DETAILS
        })
        .least(400, 280)
        .into()
    }

    fn view_traffic(&self, traffic: &Traffic, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let (locale, now) = (cx.locale, cx.now);
        let wide = cx.width >= WIDE;
        let mut columns = alloc::vec![
            Column::new(t.net_name()),
            Column::new(t.net_sent()).width(96).right(),
            Column::new(t.net_received()).width(96).right(),
        ];
        if wide {
            columns.push(Column::new(t.net_last()).width(132));
        }
        let mut rows: Vec<Usage> = traffic.usage.clone();
        rows.sort_by_cached_key(|u| self.model.label(&u.component).to_lowercase());
        let labels: Vec<(String, String)> = rows
            .iter()
            .map(|u| {
                let found = self.model.component(&u.component);
                let icon = found.map_or("component", |c| c.info.icon.as_str());
                (icon.into(), self.model.label(&u.component).into())
            })
            .collect();
        let rows = Rc::new(rows);
        let labels = Rc::new(labels);
        let (of_cells, of_labels) = (rows.clone(), labels.clone());
        let cell = move |place: Row, column: usize| -> Element<Message> {
            let (Some(usage), Some((name, label))) =
                (of_cells.get(place.index), of_labels.get(place.index))
            else {
                return spacer();
            };
            match column {
                0 => {
                    let blocked = usage.blocked.then(|| {
                        icon("warning")
                            .tone(Tone::Warning)
                            .tooltip(Texts::new(locale).net_blocked())
                    });
                    row![
                        icon(name).two_tone(),
                        text(label.as_str()).element().grow(1),
                    ]
                    .push_some(blocked)
                    .gap(8)
                    .into()
                }
                1 => text(locale.size(usage.sent)).tabular().into(),
                2 => text(locale.size(usage.received)).tabular().into(),
                _ => text(contact(usage.last, locale, now)).into(),
            }
        };
        let selected = rows
            .iter()
            .position(|u| Some(&u.component) == self.network_chosen.as_ref());
        let selection = selected.map_or(Selection::none(), Selection::single);
        let chosen = rows.clone();
        let list = table(columns, rows.len(), cell)
            .label(t.tab_network())
            .selection(&selection)
            .on_select(move |selection| {
                let row = selection.caret().and_then(|index| chosen.get(index));
                Message::ChooseNetwork(row.map(|u| u.component.clone()))
            })
            .names(move |index| labels.get(index).map_or_default(|l| l.1.clone()))
            .autofocus();
        col![
            list.grow(1),
            text(t.net_note())
                .role(TextRole::Small)
                .secondary()
                .wrap()
                .padding_xy(16, 10),
        ]
        .into()
    }

    fn view_traffic_of(&self, traffic: &Traffic, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let (locale, now) = (cx.locale, cx.now);
        let chosen = self.network_chosen.as_ref();
        let Some(usage) = traffic.usage.iter().find(|u| Some(&u.component) == chosen) else {
            return empty_state("component", t.detail_choose()).into();
        };
        let id = usage.component.clone();
        let found = self.model.component(&id);
        let heading = row![
            icon(found.map_or("component", |c| c.info.icon.as_str()))
                .size(24)
                .two_tone(),
            text(self.model.label(&id))
                .role(TextRole::Heading)
                .max_lines(2)
                .element()
                .grow(1),
        ]
        .gap(12);
        let blocked = usage.blocked.then(|| {
            row![
                icon("warning").tone(Tone::Warning),
                text(t.net_blocked()).role(TextRole::Strong),
            ]
            .gap(8)
        });
        let busy = self.changing.contains(&id);
        let change = match usage.blocked {
            true => button(t.net_give()).icon("check"),
            false => button(t.net_take()).icon("stop").danger(),
        };
        let change = change
            .enabled(!busy)
            .on_press(Message::SetBlocked(id.clone(), !usage.blocked))
            .align(Align::Start);

        let title = |title: &str| text(title).role(TextRole::Strong).element();
        let quiet = |sentence: &str| text(sentence).secondary().wrap().element();
        let section = |heading: &str, lines: Vec<Element<Message>>, none: &str| {
            let content = match lines.is_empty() {
                true => quiet(none),
                false => column(lines).gap(8).into(),
            };
            col![title(heading), content].gap(8)
        };
        let line = |first: String, second: String| -> Element<Message> {
            col![
                text(first).role(TextRole::Mono).wrap(),
                text(second).role(TextRole::Small).secondary().wrap(),
            ]
            .gap(2)
            .into()
        };
        let bytes = |sent: u64, received: u64| {
            alloc::format!(
                "{} · {}",
                t.net_up(locale.size(sent)),
                t.net_down(locale.size(received))
            )
        };

        let may = usage
            .granted
            .iter()
            .map(|target| text(address(target)).role(TextRole::Mono).wrap().into())
            .collect();
        let reached = usage
            .reached
            .iter()
            .map(|reached| {
                let when = contact(reached.last, locale, now);
                let traffic = bytes(reached.sent, reached.received);
                line(
                    address(&reached.target),
                    alloc::format!("{traffic} · {when}"),
                )
            })
            .collect();
        let open = traffic
            .connections
            .iter()
            .filter(|connection| connection.component == id)
            .map(|connection| {
                row![
                    line(
                        address(&connection.target),
                        bytes(connection.sent, connection.received),
                    )
                    .grow(1),
                    button(t.net_end())
                        .compact()
                        .icon("stop")
                        .on_press(Message::EndConnection(connection.id))
                        .key(alloc::format!("end-{}", connection.id).as_str()),
                ]
                .gap(8)
                .into()
            })
            .collect();
        let mut turned_away = usage.refused.clone();
        turned_away.sort_by_key(|refused| core::cmp::Reverse(refused.last));
        let mut refused: Vec<Element<Message>> = turned_away
            .iter()
            .map(|refused| {
                let reason = match refused.reason {
                    Refusal::NotGranted => t.net_not_granted(),
                    Refusal::Blocked => t.net_access_taken(),
                    Refusal::LocalAddress => t.net_local(),
                };
                let detail = alloc::format!(
                    "{reason} · {} · {}",
                    t.net_times(i64::from(refused.count)),
                    contact(refused.last, locale, now)
                );
                line(address(&refused.target), detail)
            })
            .collect();
        if usage.refused_total > 0 {
            refused.push(quiet(&t.net_requests(usage.refused_total as i64)));
        }
        col![heading]
            .push_some(blocked)
            .push(change)
            .push(section(t.net_may(), may, ""))
            .push(section(t.net_open(), open, t.net_none_open()))
            .push(section(t.net_reached(), reached, t.net_none_reached()))
            .push(section(t.net_refused(), refused, t.net_none_refused()))
            .gap(16)
            .padding(16)
    }
}
