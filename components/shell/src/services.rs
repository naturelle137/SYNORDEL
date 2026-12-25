//! The action service: what can be done, and questions of others for the
//! user's word.

use alloc::rc::Rc;

use synordel_appkit::contracts::actions::consent::Event;
use synordel_appkit::contracts::audio::Sound;
use synordel_rt::exec::{Either, select};

use crate::shell::Shell;
use crate::state::Opening;

impl Shell {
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
