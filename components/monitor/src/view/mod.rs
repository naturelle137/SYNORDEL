//! The interface: a line of measured values above four views.

mod access;
mod components;
mod log;
mod network;
mod performance;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::time::Duration;

use synordel_appkit::contracts::components::components::ComponentError;
use synordel_appkit::contracts::manifest::ComponentSpec;
use synordel_appkit::ui::*;
use synordel_appkit::{Connections, Explain, Recovery, about};
use synordel_i18n::{Language, Locale};
use synordel_idl::CallError;

use crate::graph::{Surroundings, plain, surroundings};
use crate::model::{Component, Incident, Model};
use crate::source::{Event as SourceEvent, NetworkProblem, Source, Traffic};
use crate::texts::Texts;
use log::LogView;

/// The component manager: it cannot be ended.
const MANAGER: &str = "init";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Components,
    Access,
    Performance,
    Log,
    Network,
}

/// Nanoseconds in which a restart belongs to what the user has done.
const ANSWERED: i64 = 3_000_000_000;

const TABS: [Tab; 5] = [
    Tab::Components,
    Tab::Access,
    Tab::Performance,
    Tab::Log,
    Tab::Network,
];

#[derive(Clone)]
pub enum Message {
    Source(SourceEvent),
    Connections,
    Show(Tab),
    Choose(Option<String>),
    /// A component on the page about the network.
    ChooseNetwork(Option<String>),
    EndConnection(u64),
    SetBlocked(String, bool),
    ConnectionEnded(Result<(), NetworkProblem>),
    Blocked(String, bool, Result<(), NetworkProblem>),
    Sort(usize, bool),
    Restart(String),
    Restarted(String, Result<(), CallError<ComponentError>>),
    /// The user wants to end a component; applications need a second word.
    End(String),
    EndNow(String),
    Ended(String, Result<Recovery, CallError<ComponentError>>),
    KeepIt,
    About(bool),
    Log(log::Message),
}

/// The application "System".
pub struct Monitor {
    source: Rc<dyn Source>,
    connections: Connections,
    declared: Rc<Vec<ComponentSpec>>,
    /// Language the texts of the samples have.
    language: Language,
    model: Model,
    tab: Tab,
    /// Components in the order of the table.
    rows: Rc<Vec<Rc<Component>>>,
    sort: (usize, bool),
    chosen: Option<String>,
    /// Being ended or restarted right now, by the user.
    busy: BTreeSet<String>,
    /// When the user has ended or restarted a component: the next sample may
    /// come after the answer and is no news then.
    handled: BTreeMap<String, i64>,
    /// What happened last to a component, and when.
    reports: BTreeMap<String, (i64, String)>,
    asking: Option<String>,
    about: bool,
    log: LogView,
    /// `None` until the network service has answered, and while it does not.
    traffic: Option<Rc<Traffic>>,
    network_chosen: Option<String>,
    /// Components whose access is being changed.
    changing: BTreeSet<String>,
}

impl Monitor {
    pub fn new(source: Rc<dyn Source>, connections: Connections) -> Monitor {
        Monitor {
            declared: source.declared(),
            source,
            connections,
            language: Language::default(),
            model: Model::default(),
            traffic: None,
            network_chosen: None,
            changing: BTreeSet::new(),
            tab: Tab::Components,
            rows: Rc::default(),
            sort: (0, true),
            chosen: None,
            busy: BTreeSet::new(),
            handled: BTreeMap::new(),
            reports: BTreeMap::new(),
            asking: None,
            about: false,
            log: LogView::default(),
        }
    }

    /// Starts on `tab`.
    pub fn on(mut self, tab: Tab) -> Monitor {
        self.tab = tab;
        self
    }

    fn watch(&self) -> Task<Message> {
        let (source, language) = (self.source.clone(), self.language);
        Task::run(move |sender| {
            let report = move |event| sender.send(Message::Source(event));
            source.watch(language, Rc::new(report))
        })
    }

    fn sort_rows(&mut self) {
        let mut rows = self.model.components.clone();
        let (column, ascending) = self.sort;
        let name = |a: &Rc<Component>, b: &Rc<Component>| {
            let (a, b) = (a.info.label.to_lowercase(), b.info.label.to_lowercase());
            a.cmp(&b)
        };
        rows.sort_by(|a, b| {
            let order = match column {
                1 => (a.info.state as u32).cmp(&(b.info.state as u32)),
                2 => a
                    .cpu
                    .last()
                    .partial_cmp(&b.cpu.last())
                    .unwrap_or(Ordering::Equal),
                3 => a.info.memory.cmp(&b.info.memory),
                4 => a.info.restarts.cmp(&b.info.restarts),
                _ => name(a, b),
            };
            let order = if ascending { order } else { order.reverse() };
            order.then_with(|| name(a, b))
        });
        self.rows = Rc::new(rows);
    }

    fn spec(&self, id: &str) -> Option<&ComponentSpec> {
        self.declared.iter().find(|spec| spec.id == id)
    }

    /// Everything next to a component, as far as it is known.
    fn around(&self, id: &str) -> Surroundings {
        if self.declared.is_empty() {
            let component = self.model.component(id);
            return component.map_or_default(|c| plain(&c.info.grants));
        }
        surroundings(&self.declared, id, self.language)
    }

    /// Puts a sentence about a component on record and shows it.
    fn report(&mut self, id: &str, toast: Toast<Message>, text: String, cx: &Cx) -> Task<Message> {
        self.reports.insert(id.into(), (cx.now, text));
        Task::toast(toast)
    }

    fn take_event(&mut self, event: SourceEvent, cx: &Cx) -> Task<Message> {
        let sample = match event {
            SourceEvent::Sample(sample) => sample,
            SourceEvent::Storage(storage) => {
                self.model.storage = Some(storage);
                return Task::none();
            }
            SourceEvent::Network(traffic) => {
                self.take_traffic(traffic);
                return Task::none();
            }
            SourceEvent::ShowNetwork => {
                self.tab = Tab::Network;
                return Task::none();
            }
        };
        let incidents = self.model.push((*sample).clone());
        self.sort_rows();
        if self.chosen.is_none() {
            self.chosen = self.rows.first().map(|c| c.info.id.clone());
        }
        let t = Texts::new(cx.locale);
        let mut task = Task::none();
        for incident in incidents {
            let (Incident::Restarted(id) | Incident::Failed(id)) = &incident;
            let handled = self.handled.get(id);
            let recently = handled.is_some_and(|at| cx.now.saturating_sub(*at) < ANSWERED);
            if self.busy.contains(id) || recently {
                // The user did that; the answer brings the sentence.
                continue;
            }
            let name = String::from(self.model.label(id));
            let (toast, text) = match incident {
                Incident::Restarted(_) => {
                    let text = t.report_crashed(&name);
                    (Toast::new(text.as_str()).icon("restart"), text)
                }
                Incident::Failed(_) => {
                    let text = t.report_failed(&name);
                    (Toast::problem(text.as_str()), text)
                }
            };
            task = task.and(self.report(id, toast, text, cx));
        }
        task
    }

    /// One sentence about what became of a component the user has ended.
    fn ended(&mut self, id: &str, recovery: Recovery, cx: &Cx) -> Task<Message> {
        let t = Texts::new(cx.locale);
        let name = String::from(self.model.label(id));
        let application = self.model.component(id).is_some_and(|c| c.info.application);
        let text = match recovery {
            Recovery::Back(time) => t.report_back(&name, short_time(time, cx.locale)),
            Recovery::Stopped if application => t.report_closed(&name),
            Recovery::Stopped => t.report_stopped(&name),
            Recovery::Failed => t.report_gone(&name),
        };
        let toast = match recovery {
            Recovery::Failed => Toast::problem(text.as_str()),
            _ => Toast::new(text.as_str()),
        };
        self.report(id, toast, text, cx)
    }
}

/// A duration with as many digits as it is worth: `0,3 ms`.
pub fn short_time(time: Duration, locale: Locale) -> String {
    let milliseconds = time.as_secs_f64() * 1000.0;
    if milliseconds >= 1000.0 {
        return locale.duration(time.as_nanos() as u64);
    }
    let digits = if milliseconds < 9.95 { 1 } else { 0 };
    let value = locale.decimal(milliseconds.max(0.1), digits);
    Texts::new(locale).report_milliseconds(value)
}

/// Per cent of a processor, for a narrow column.
pub fn processor_share(value: f32, locale: Locale) -> String {
    let digits = if value < 9.95 { 1 } else { 0 };
    let mut text = locale.decimal(value.into(), digits);
    text.push_str("\u{a0}%");
    text
}

impl App for Monitor {
    type Message = Message;

    fn start(&mut self, cx: &Cx) -> Task<Message> {
        self.language = cx.locale.language;
        self.connections
            .watch(Message::Connections)
            .and(self.watch().keyed("watch"))
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let names = [
            t.tab_components(),
            t.tab_access(),
            t.tab_performance(),
            t.tab_log(),
            t.tab_network(),
        ];
        let current = TABS.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let menu = move || {
            Menu::new()
                .item(t.action_about(), Message::About(true))
                .icon("info")
        };
        // The line below the tabs goes through under the button.
        let bar = stack![
            tabs(names, current).on_select(|index| Message::Show(TABS[index])),
            row![spacer(), icon_button("more", t.action_more()).menu(menu)].padding_xy(8, 0),
        ]
        .background(Tone::Plane);
        let content: Element<Message> = if self.model.is_empty() {
            col![spacer(), working().label(t.waiting()), spacer()].padding(48)
        } else {
            match self.tab {
                Tab::Components => self.view_components(cx),
                Tab::Access => self.view_access(cx),
                Tab::Performance => self.view_performance(cx),
                Tab::Log => self.log.view(cx, &self.model),
                Tab::Network => self.view_network(cx),
            }
        };
        let mut view = col![self.view_metrics(cx), divider(), bar, content.grow(1)]
            .push_some(self.connections.notice(cx.locale))
            .element();
        for (tab, digit) in TABS.into_iter().zip(['1', '2', '3', '4', '5']) {
            view = view.shortcut(Shortcut::ctrl(digit), Message::Show(tab));
        }
        let question = self.asking.as_ref().map(|id| {
            dialog(t.ask_title(self.model.label(id)))
                .icon("warning", Tone::Warning)
                .text(t.ask_text())
                .cancel(t.action_cancel(), Message::KeepIt)
                .confirm_danger(t.action_end(), Message::EndNow(id.clone()))
        });
        let about = self.about.then(|| {
            let system = Some(&self.model.system);
            about(t.name(), "cpu", system, cx.locale, Message::About(false))
        });
        stack![view].push_some(question).push_some(about).into()
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        if cx.locale.language != self.language {
            self.language = cx.locale.language;
            let watch = self.watch().keyed("watch");
            return self.update(message, cx).and(watch);
        }
        match message {
            Message::Source(event) => return self.take_event(event, cx),
            Message::Connections => {}
            Message::Show(tab) => {
                self.tab = tab;
                if tab == Tab::Log {
                    return LogView::read(&*self.source);
                }
            }
            Message::Choose(id) => self.chosen = id,
            Message::ChooseNetwork(id) => self.network_chosen = id,
            Message::EndConnection(id) => {
                let answer = self.source.end_connection(id);
                return Task::perform(answer, Message::ConnectionEnded);
            }
            Message::ConnectionEnded(result) => return self.connection_ended(result, cx),
            Message::SetBlocked(id, blocked) => {
                // One change at a time for each component.
                if !self.changing.insert(id.clone()) {
                    return Task::none();
                }
                let answer = self.source.set_blocked(&id, blocked);
                return Task::perform(answer, move |result| {
                    Message::Blocked(id, blocked, result)
                });
            }
            Message::Blocked(id, blocked, result) => {
                self.changing.remove(&id);
                return self.blocked(&id, blocked, result, cx);
            }
            Message::Sort(column, ascending) => {
                self.sort = (column, ascending);
                self.sort_rows();
            }
            // Also by keyboard, where a disabled button does not hold it back.
            Message::Restart(id) | Message::End(id) if id == MANAGER || self.busy.contains(&id) => {
            }
            Message::Restart(id) => {
                self.busy.insert(id.clone());
                let answer = self.source.restart(&id);
                return Task::perform(answer, move |result| Message::Restarted(id, result));
            }
            Message::Restarted(id, result) => {
                self.busy.remove(&id);
                self.handled.insert(id.clone(), cx.now);
                let name = String::from(self.model.label(&id));
                return match result {
                    Ok(()) => {
                        let text = Texts::new(cx.locale).report_restarted(&name);
                        self.report(&id, Toast::new(text.as_str()), text, cx)
                    }
                    Err(error) => Task::toast(Toast::problem(error.explain(cx.locale))),
                };
            }
            Message::End(id) => {
                let is_application = |c: &Rc<Component>| c.info.application;
                if self.model.component(&id).is_some_and(is_application) {
                    self.asking = Some(id);
                } else {
                    return Task::message(Message::EndNow(id));
                }
            }
            Message::EndNow(id) => {
                self.asking = None;
                self.busy.insert(id.clone());
                let answer = self.source.end(&id);
                return Task::perform(answer, move |result| Message::Ended(id, result));
            }
            Message::Ended(id, result) => {
                self.busy.remove(&id);
                self.handled.insert(id.clone(), cx.now);
                return match result {
                    Ok(recovery) => self.ended(&id, recovery, cx),
                    Err(error) => Task::toast(Toast::problem(error.explain(cx.locale))),
                };
            }
            Message::KeepIt => self.asking = None,
            Message::About(open) => self.about = open,
            Message::Log(message) => {
                let shown = self.tab == Tab::Log;
                return self.log.update(message, shown, &*self.source, cx);
            }
        }
        Task::none()
    }

    fn title(&self, cx: &Cx) -> Option<String> {
        Some(Texts::new(cx.locale).name().into())
    }
}
