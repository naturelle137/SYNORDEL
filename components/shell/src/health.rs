//! Components: the applications for the rail, and reports about whatever ends
//! without having been asked to.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_appkit::contracts::components::components::{Info, State as Run};
use synordel_appkit::contracts::storage::object_store::{Health, Place};
use synordel_i18n::Language;
use synordel_rt::exec::{Either, select};

use crate::shell::Shell;
use crate::state::{Answer, Report, Weight};

const OWN: &str = "shell";
pub const MONITOR: &str = "monitor";

/// What has happened to a component since the last look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incident {
    Restarted(String),
    /// Restarts did not help.
    Failed(String),
    /// An application has crashed. Nobody starts it again by itself.
    Ended(String),
}

pub fn incidents(before: &[Info], now: &[Info]) -> Vec<Incident> {
    let mut found = Vec::new();
    for info in now.iter().filter(|info| info.id != OWN) {
        let Some(old) = before.iter().find(|old| old.id == info.id) else {
            continue;
        };
        let failed = info.state == Run::Failed && old.state != Run::Failed;
        if failed && info.application {
            found.push(Incident::Ended(info.id.clone()));
        } else if failed {
            found.push(Incident::Failed(info.id.clone()));
        } else if info.restarts > old.restarts && !info.application {
            found.push(Incident::Restarted(info.id.clone()));
        }
    }
    found
}

impl Shell {
    pub(crate) async fn follow_components(self: Rc<Self>) {
        let components = self.links.components.clone();
        components
            .serve(|components| {
                let shell = self.clone();
                async move {
                    let mut events = components.events();
                    let mut spoken = 0;
                    loop {
                        let locale = shell.locale();
                        let _ = components.set_locale(locale.language.code());
                        let Ok(list) = components.list().await else {
                            return;
                        };
                        shell.take_components(list);
                        // Which one does not matter: all are read again.
                        let changed = select(events.next(), shell.language.next(&mut spoken));
                        if let Either::First(None) = changed.await {
                            return;
                        }
                    }
                }
            })
            .await;
    }

    fn take_components(self: &Rc<Self>, list: Vec<Info>) {
        let before = self.state.borrow().components.clone();
        let found = incidents(&before, &list);
        let is_new = |a: &Info, b: &Info| {
            (&a.id, &a.label, &a.icon, a.state, a.instances, a.restarts)
                != (&b.id, &b.label, &b.icon, b.state, b.instances, b.restarts)
        };
        let changed =
            before.len() != list.len() || before.iter().zip(&list).any(|(a, b)| is_new(a, b));
        if changed {
            self.change(|state| state.components = Rc::new(list));
        }
        if !self.state.borrow().ending {
            for incident in found {
                self.report_incident(&incident);
            }
        }
    }

    fn report_incident(self: &Rc<Self>, incident: &Incident) {
        let is_watched = {
            let state = self.state.borrow();
            state
                .focused()
                .is_some_and(|window| window.component == MONITOR)
        };
        if is_watched && matches!(incident, Incident::Restarted(_)) {
            // "System" says that itself, with how long it took.
            return;
        }
        let t = self.texts();
        let (Incident::Restarted(id) | Incident::Failed(id) | Incident::Ended(id)) = incident;
        let label = {
            let state = self.state.borrow();
            let info = state.component(id);
            info.map_or_else(|| id.clone(), |info| info.label.clone())
        };
        let name = self.name_of(id, &label);
        let (weight, text, answer) = match incident {
            Incident::Restarted(_) => (Weight::News, t.health_restarted(name), None),
            Incident::Failed(_) => (
                Weight::Problem,
                t.health_failed(name),
                Some(Answer::Start(MONITOR.into())),
            ),
            Incident::Ended(_) => (
                Weight::Problem,
                t.health_ended(label),
                Some(Answer::Reopen(id.clone(), None)),
            ),
        };
        self.add_report(Report {
            id: 0,
            weight,
            text,
            answer,
            lasts: false,
            about: Some(alloc::format!("component {id}")),
        });
    }

    /// The component as the subject of a sentence.
    fn name_of(&self, id: &str, label: &str) -> String {
        let t = self.texts();
        match id {
            "xhci" => t.health_input(),
            "display" => t.health_display(),
            "nvme" => t.health_disk(),
            "pci" => t.health_devices(),
            "storage" => t.health_storage(),
            "compositor" => t.health_compositor(),
            "settings" => t.health_settings(),
            "actions" => t.health_actions(),
            "intent" => t.health_intent(),
            _ => return quoted(label, self.locale().language),
        }
        .to_string()
    }

    /// Says once that nothing survives the end of the machine, or that the
    /// disk is failing.
    pub(crate) fn warn_medium(self: &Rc<Self>) {
        let medium = self.state.borrow().medium.clone();
        let Some(medium) = medium else {
            return;
        };
        let t = self.texts();
        let why = match medium.place {
            Place::Disk => None,
            Place::NoDisk => Some(t.volatile_no_disk()),
            Place::NoPartition => Some(t.volatile_no_partition()),
            Place::Foreign => Some(t.volatile_foreign()),
            Place::Newer => Some(t.volatile_newer()),
            Place::Damaged => Some(t.volatile_damaged()),
            Place::Failed => Some(t.volatile_failed()),
        };
        let text = match (why, medium.health) {
            (Some(why), _) => t.volatile_warning(why),
            (None, Health::Good) => return,
            (None, Health::BadSector) => t.disk_bad_sector().into(),
            (None, Health::ReadOnly) => t.disk_read_only().into(),
        };
        self.add_report(Report {
            id: 0,
            weight: Weight::Problem,
            text,
            answer: None,
            lasts: true,
            about: Some("medium".into()),
        });
    }
}

pub fn quoted(name: &str, language: Language) -> String {
    match language {
        Language::German => alloc::format!("„{name}“"),
        Language::English => alloc::format!("“{name}”"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_worth_a_report() {
        let info = |id: &str, state, restarts, application| Info {
            id: id.into(),
            state,
            restarts,
            application,
            ..Info::default()
        };
        let before = [
            info("xhci", Run::Running, 1, false),
            info("nvme", Run::Restarting, 6, false),
            info("console", Run::Running, 0, true),
            info("note", Run::Running, 0, true),
            info("shell", Run::Running, 0, false),
        ];
        let now = [
            info("xhci", Run::Running, 2, false),
            info("nvme", Run::Failed, 7, false),
            info("console", Run::Failed, 0, true),
            // Closed by the user
            info("note", Run::Stopped, 0, true),
            info("shell", Run::Running, 3, false),
            info("new", Run::Failed, 9, false),
        ];
        let found = incidents(&before, &now);
        assert_eq!(
            found,
            [
                Incident::Restarted("xhci".into()),
                Incident::Failed("nvme".into()),
                Incident::Ended("console".into()),
            ]
        );
        assert!(incidents(&now, &now).is_empty());
        assert!(incidents(&[], &now).is_empty());
    }
}
