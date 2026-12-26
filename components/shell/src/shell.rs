//! The shell as one thing: its connections, its state, and what the parts of
//! the desktop ask it to do. Everything that takes time runs in a task, so
//! that no part ever waits for a service.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_action_kit::Offer;
use synordel_appkit::contracts::actions::{Actions, Consent};
use synordel_appkit::contracts::audio::{Audio, AudioControl, Sound};
use synordel_appkit::contracts::media::Playback;
use synordel_appkit::contracts::common::{ObjectId, Property, Value};
use synordel_appkit::contracts::components::Components;
use synordel_appkit::contracts::compositor::ShellControl;
use synordel_appkit::contracts::image::ImageDecoder;
use synordel_appkit::contracts::intent::Intent;
use synordel_appkit::contracts::network::{NetworkStatus, TimeSync};
use synordel_appkit::contracts::settings::Settings;
use synordel_appkit::contracts::storage::ObjectStore;
use synordel_appkit::contracts::update::Start;
use synordel_appkit::{Connections, Explain, Kit, Link};
use synordel_i18n::Locale;
use synordel_rt::exec;
use synordel_rt::sync::Notify;

use crate::state::{Answer, Job, Opening, Report, State, Undo, Watch, Weight};
use crate::texts::Texts;

/// Reports at once; the oldest one that does not last gives way.
const REPORTS: usize = 3;

pub struct Links {
    pub desktop: Link<ShellControl>,
    pub storage: Link<ObjectStore>,
    pub components: Link<Components>,
    pub settings: Link<Settings>,
    pub actions: Link<Actions>,
    pub consent: Link<Consent>,
    pub intent: Link<Intent>,
    pub decoder: Link<ImageDecoder>,
    pub audio: Link<Audio>,
    pub loudness: Link<AudioControl>,
    pub playback: Link<Playback>,
    pub network: Link<NetworkStatus>,
    pub time: Link<TimeSync>,
    pub start: Link<Start>,
}

impl Links {
    fn new(kit: &Kit) -> Links {
        Links {
            desktop: kit.link("shell"),
            storage: kit.link("storage"),
            components: kit.link("components"),
            settings: kit.link("settings"),
            actions: kit.link("actions"),
            consent: kit.link("consent"),
            intent: kit.link("intent"),
            decoder: kit.link("decoder"),
            audio: kit.link("audio"),
            loudness: kit.link("loudness"),
            playback: kit.link("playback"),
            network: kit.link("network"),
            time: kit.link("time"),
            start: kit.link("start"),
        }
    }
}

/// Property of an object that is about to be written.
pub(crate) type Pending = BTreeMap<(ObjectId, &'static str), Value>;

pub struct Shell {
    pub links: Links,
    pub connections: Connections,
    pub state: RefCell<State>,
    pub watch: Rc<Watch>,
    /// Texts of services are asked for again in another language.
    pub(crate) language: Watch,
    pub(crate) offer: RefCell<Option<Offer>>,
    pub(crate) pending: RefCell<Pending>,
    pub(crate) write: Notify,
    pub(crate) written: Notify,
    pub(crate) save: Notify,
    /// Contexts whose views have been opened again in this session.
    pub(crate) restored: RefCell<BTreeSet<ObjectId>>,
    /// Those whose views are being opened right now.
    pub(crate) restoring: RefCell<BTreeSet<ObjectId>>,
    /// The windows are not complete: the compositor has just started again.
    pub(crate) settling: Cell<bool>,
    /// Context the compositor shows, as far as the shell knows.
    pub(crate) told: Cell<Option<ObjectId>>,
    /// The compositor has said which windows there are.
    pub(crate) counted: Cell<bool>,
    /// Views are opened again only when the desktop is there.
    pub(crate) complete: Cell<bool>,
    pub(crate) previewing: Cell<bool>,
    /// Counts what was read from the store, for previews of collections.
    pub(crate) changes: Cell<u64>,
    /// The user has chosen English when the system was started.
    pub(crate) starts_english: bool,
    /// When the user has last done something that can be taken back.
    pub(crate) acted: Cell<i64>,
    next: Cell<u64>,
}

impl Shell {
    pub fn new(kit: &Kit) -> Rc<Shell> {
        Rc::new(Shell {
            links: Links::new(kit),
            connections: kit.connections().clone(),
            state: RefCell::default(),
            watch: Rc::default(),
            language: Watch::default(),
            offer: RefCell::new(None),
            pending: RefCell::default(),
            write: Notify::new(),
            written: Notify::new(),
            save: Notify::new(),
            restored: RefCell::default(),
            restoring: RefCell::default(),
            settling: Cell::new(false),
            told: Cell::new(None),
            counted: Cell::new(false),
            complete: Cell::new(false),
            previewing: Cell::new(false),
            changes: Cell::new(0),
            starts_english: matches!(
                kit.startup().argument("locale"),
                Some(Value::Text(language)) if language == "en"
            ),
            acted: Cell::new(0),
            next: Cell::new(1),
        })
    }

    pub fn locale(&self) -> Locale {
        self.state.borrow().locale
    }

    pub fn texts(&self) -> Texts {
        Texts::new(self.locale())
    }

    /// Changes the state and tells all parts.
    pub fn change<R>(&self, change: impl FnOnce(&mut State) -> R) -> R {
        let result = change(&mut self.state.borrow_mut());
        self.watch.notify();
        result
    }

    /// Runs `work` beside everything else.
    pub(crate) fn spawn<F: Future<Output = ()> + 'static>(
        self: &Rc<Self>,
        work: impl FnOnce(Rc<Shell>) -> F,
    ) {
        drop(exec::spawn(work(self.clone())));
    }

    pub(crate) fn number(&self) -> u64 {
        let number = self.next.get();
        self.next.set(number + 1);
        number
    }

    // ---- what is above the desktop ------------------------------------------

    pub fn open(&self, opening: Opening) {
        self.change(|state| {
            state.hint = None;
            state.openings.push_back(opening);
        });
    }

    // ---- reports ------------------------------------------------------------

    pub fn report(
        self: &Rc<Self>,
        weight: Weight,
        text: impl Into<String>,
        answer: Option<Answer>,
    ) {
        self.add_report(Report {
            id: 0,
            weight,
            text: text.into(),
            answer,
            lasts: false,
            // One report about what was done is enough: the way back from
            // earlier things is in the log.
            about: (weight == Weight::Done).then(|| "done".into()),
        });
    }

    pub fn problem(self: &Rc<Self>, text: impl Into<String>) {
        self.report(Weight::Problem, text, None);
    }

    pub fn add_report(self: &Rc<Self>, report: Report) {
        let id = self.number();
        match report.weight {
            Weight::Problem => self.chime(Sound::Refusal),
            Weight::News => self.chime(Sound::Notice),
            Weight::Done => {}
        }
        if matches!(report.answer, Some(Answer::Undo(_))) {
            self.acted.set(synordel_rt::time::unix_time());
        }
        self.change(|state| {
            let same = |other: &Report| other.about.is_some() && other.about == report.about;
            state.reports.retain(|other| !same(other));
            if state.reports.len() >= REPORTS {
                let oldest = state.reports.iter().position(|report| !report.lasts);
                state.reports.remove(oldest.unwrap_or(0));
            }
            state.reports.push(Report { id, ..report });
        });
    }

    pub fn dismiss(&self, id: u64) {
        self.change(|state| state.reports.retain(|report| report.id != id));
    }

    pub fn answer(self: &Rc<Self>, report: u64) {
        let found = {
            let state = self.state.borrow();
            let found = state.reports.iter().find(|other| other.id == report);
            found.and_then(|report| report.answer.clone())
        };
        self.dismiss(report);
        match found {
            Some(Answer::Undo(undo)) => self.undo(undo),
            Some(Answer::Start(id)) => self.start(&id),
            Some(Answer::Reopen(id, object)) => {
                self.spawn(|shell| async move { shell.launch(&id, object).await });
            }
            Some(Answer::EndWindow(id)) => self.end_window(id),
            None => {}
        }
    }

    // ---- actions ------------------------------------------------------------

    /// Shows that something takes longer as long as `work` runs.
    pub(crate) async fn working<T>(
        self: &Rc<Self>,
        text: String,
        work: impl Future<Output = T>,
    ) -> T {
        let id = self.number();
        self.change(|state| state.jobs.push(Job { id, text }));
        let result = work.await;
        self.change(|state| state.jobs.retain(|job| job.id != id));
        result
    }

    pub fn undo(self: &Rc<Self>, undo: Undo) {
        self.spawn(|shell| async move {
            let locale = shell.locale();
            let result = match undo {
                Undo::Action(token) => {
                    synordel_appkit::undo(&shell.links.actions, token, locale).await
                }
                Undo::Plan(token) => shell.undo_plan(token).await,
            };
            match result {
                Ok(text) => shell.report(Weight::Done, text, None),
                Err(problem) => shell.problem(problem),
            }
        });
    }

    async fn undo_plan(&self, token: u64) -> Result<String, String> {
        let t = self.texts();
        // The plan belongs to this connection; another one does not know it.
        let Some(intent) = self.links.intent.client().await else {
            return Err(t.undo_gone().into());
        };
        match intent.undo(token).await {
            Ok(text) if text.is_empty() => Ok(t.undo_done().into()),
            Ok(text) => Ok(text),
            Err(error) if error.service().is_some() => Err(t.undo_changed().into()),
            Err(_) => Err(t.undo_gone().into()),
        }
    }

    /// Takes back whatever was done last, by anybody the user has let do it.
    pub fn undo_last(self: &Rc<Self>) {
        self.act("system.undo", Vec::new());
    }

    /// Runs an action and reports about it.
    pub fn act(self: &Rc<Self>, action: &str, arguments: Vec<Property>) {
        let action = String::from(action);
        self.spawn(|shell| async move {
            let _ = shell.run_action(&action, arguments).await;
        });
    }

    /// Like [`Shell::act`], for whoever needs the result.
    pub(crate) async fn run_action(
        self: &Rc<Self>,
        action: &str,
        arguments: Vec<Property>,
    ) -> Option<Value> {
        let locale = self.locale();
        let call = synordel_appkit::invoke(&self.links.actions, action, &arguments, locale);
        match call.await {
            Ok(outcome) => {
                let undo = (outcome.undo != 0).then_some(Answer::Undo(Undo::Action(outcome.undo)));
                if !outcome.summary.is_empty() || undo.is_some() {
                    self.report(Weight::Done, outcome.summary, undo);
                }
                Some(outcome.value)
            }
            Err(problem) => {
                self.problem(problem);
                None
            }
        }
    }

    /// Runs an irreversible action the user has just agreed to.
    pub(crate) fn act_with_consent(self: &Rc<Self>, action: &str, arguments: Vec<Property>) {
        let action = String::from(action);
        self.spawn(|shell| async move {
            let ends = crate::session::ends_system(&action);
            if ends {
                shell.prepare_end().await;
            }
            match shell.with_consent(&action, &arguments).await {
                Ok(summary) => shell.report(Weight::Done, summary, None),
                Err(problem) => {
                    if ends {
                        shell.cancel_end();
                    }
                    shell.problem(problem);
                }
            }
        });
    }

    async fn with_consent(&self, action: &str, arguments: &[Property]) -> Result<String, String> {
        let locale = self.locale();
        let grant = |consent: <Consent as synordel_idl::Contract>::Client| async move {
            consent.grant(action, arguments).await
        };
        let token = self.links.consent.call(grant).await;
        let token = token.map_err(|error| error.explain(locale))?;
        let gone = || String::from(self.texts().problem_gone());
        let actions = self.links.actions.client().await.ok_or_else(gone)?;
        let _ = actions.set_locale(locale.language.code());
        let call = actions.invoke_with_consent(action, arguments, token);
        match call.await {
            Ok(outcome) => Ok(outcome.summary),
            Err(error) => {
                let reason = actions.reason().await.unwrap_or_default();
                Err(match reason.is_empty() {
                    true => error.explain(locale),
                    false => reason,
                })
            }
        }
    }

    /// The user's word on something another component wants to do.
    pub fn answer_request(self: &Rc<Self>, id: u64, allow: bool) {
        let request = self.change(|state| {
            let at = state.requests.iter().position(|request| request.id == id);
            at.map(|at| state.requests.remove(at))
        });
        let Some(request) = request else { return };
        self.spawn(|shell| async move {
            if allow && crate::session::ends_system(&request.action) {
                shell.prepare_end().await;
                // Whoever asked may not ask again.
                let later = shell.clone();
                drop(exec::spawn(async move {
                    synordel_rt::time::sleep(core::time::Duration::from_secs(20)).await;
                    later.cancel_end();
                }));
            }
            let answer = |consent: <Consent as synordel_idl::Contract>::Client| async move {
                consent.answer(id, allow).await
            };
            let result = shell.links.consent.call(answer).await;
            let t = shell.texts();
            let holder = {
                let state = shell.state.borrow();
                let info = state.component(&request.holder);
                info.map_or(request.holder.clone(), |info| info.label.clone())
            };
            match result {
                // Whoever has waited does it now and reports it.
                Ok(()) if allow && request.waits => {}
                Ok(()) if allow => {
                    shell.report(Weight::Done, t.consent_given(&holder), None);
                }
                Ok(()) => shell.report(Weight::Done, t.consent_refused(&holder), None),
                Err(_) => shell.problem(t.consent_expired()),
            }
        });
    }

    /// Changes a setting. The desktop follows when the service says so.
    pub fn set(self: &Rc<Self>, key: &'static str, value: Value) {
        self.spawn(|shell| async move {
            let set = |settings: <Settings as synordel_idl::Contract>::Client| {
                let value = value.clone();
                async move { settings.set(key, &value).await }
            };
            if shell.links.settings.call(set).await.is_err() {
                shell.problem(shell.texts().problem_setting());
            }
        });
    }
}
