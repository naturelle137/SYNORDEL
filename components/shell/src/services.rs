//! The action service: what can be done, and questions of others for the
//! user's word.

use alloc::rc::Rc;

use synordel_appkit::contracts::actions::consent::Event;
use synordel_appkit::contracts::audio::Sound;
use synordel_appkit::contracts::network::{network_status, time_sync};
use synordel_appkit::contracts::update::start::Outcome;
use synordel_rt::exec::{Either, select};

use crate::shell::Shell;
use crate::state::{Opening, Report, Weight};

impl Shell {
    /// The desktop is there: the start of this version has succeeded. A new
    /// version is announced once, and so is one that had to give way.
    pub(crate) async fn confirm_start(self: Rc<Self>) {
        // Not granted on a system without updates.
        let Some(start) = self.links.start.client().await else {
            return;
        };
        let Ok(answer) = start.confirm().await else {
            return;
        };
        let t = self.texts();
        let (weight, text) = match answer.outcome {
            Outcome::Nothing => return,
            Outcome::Updated => (Weight::News, t.update_running(answer.version.as_str())),
            Outcome::Reverted => (Weight::Problem, t.update_reverted(answer.version.as_str())),
        };
        self.add_report(Report {
            id: 0,
            weight,
            text: text.into(),
            answer: None,
            lasts: true,
            about: Some("update".into()),
        });
    }

    /// The connection, for the bar.
    pub(crate) async fn follow_network(self: Rc<Self>) {
        let network = self.links.network.clone();
        network
            .serve(|network| {
                let shell = self.clone();
                async move {
                    let mut events = network.events();
                    let mut state = network.state().await.ok();
                    while let Some(known) = state {
                        shell.change(|state| state.network = Some(known));
                        state = events.next().await.map(|event| match event {
                            network_status::Event::Changed { state } => state,
                        });
                    }
                }
            })
            .await;
    }

    /// Where the time comes from. A new time is also a change of the clock.
    pub(crate) async fn follow_time(self: Rc<Self>) {
        let time = self.links.time.clone();
        time.serve(|time| {
            let shell = self.clone();
            async move {
                let mut events = time.events();
                let mut state = time.state().await.ok();
                while let Some(known) = state {
                    shell.change(|state| state.time = Some(known));
                    state = events.next().await.map(|event| match event {
                        time_sync::Event::Changed { state } => state,
                    });
                }
            }
        })
        .await;
    }

    pub(crate) async fn follow_actions(self: Rc<Self>) {
        let actions = self.links.actions.clone();
        actions
            .serve(|actions| {
                let shell = self.clone();
                async move {
                    let mut events = actions.events();
                    let mut spoken = 0;
                    loop {
                        let _ = actions.set_locale(shell.locale().language.code());
                        let Ok(list) = actions.list().await else {
                            return;
                        };
                        shell.change(|state| state.actions = Rc::new(list));
                        let changed = select(events.next(), shell.language.next(&mut spoken));
                        if let Either::First(None) = changed.await {
                            return;
                        }
                    }
                }
            })
            .await;
    }

    pub(crate) async fn follow_requests(self: Rc<Self>) {
        let consent = self.links.consent.clone();
        consent
            .serve(|consent| {
                let shell = self.clone();
                async move {
                    let mut events = consent.events();
                    let _ = consent.set_locale(shell.locale().language.code());
                    // Some may have come before.
                    if let Ok(requests) = consent.requests().await {
                        shell.change(|state| state.requests = requests);
                    }
                    let mut spoken = 0;
                    loop {
                        let next = select(events.next(), shell.language.next(&mut spoken));
                        match next.await {
                            Either::First(None) => return,
                            Either::First(Some(Event::Requested { request })) => {
                                shell.change(|state| {
                                    // The same one may be asked again.
                                    state.requests.retain(|other| other.id != request.id);
                                    state.requests.push(request.clone());
                                });
                                shell.chime(Sound::Notice);
                                shell.open(Opening::Consent(request));
                            }
                            Either::Second(()) => {
                                let _ = consent.set_locale(shell.locale().language.code());
                            }
                        }
                    }
                }
            })
            .await;
    }
}
