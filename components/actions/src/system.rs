//! Actions on the system: settings, components, power, questions.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use synordel_action_kit::{Failure, join};
use synordel_contracts::common::Value;
use synordel_contracts::components::Components;
use synordel_contracts::components::components::{ComponentError, State};
use synordel_contracts::settings::Settings;
use synordel_contracts::storage::ObjectStore;
use synordel_contracts::{CallError, settings::settings};
use synordel_interpreter::calc;
use synordel_rt::{Service, time};

use crate::call::{Call, Done};
use crate::catalogue::{LARGER, SCALES, SMALLER};
use crate::undo::{Obstacle, Undo};

pub struct System {
    pub components: Rc<Service<Components>>,
    pub settings: Rc<Service<Settings>>,
    pub storage: Rc<Service<ObjectStore>>,
}

/// Setting behind an action, and the name of its parameter.
fn setting(action: &str) -> Option<(&'static str, &'static str)> {
    Some(match action {
        "system.theme" => ("appearance.theme", "theme"),
        "system.language" => ("general.locale", "language"),
        "system.keymap" => ("input.keymap", "keymap"),
        "system.scale" => ("appearance.scale", "scale"),
        _ => return None,
    })
}

impl System {
    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        if let Some((key, parameter)) = setting(&call.action) {
            return self.set(call, key, parameter).await;
        }
        match call.action.as_str() {
            "component.open" => self.open(call).await,
            "component.restart" => self.restart(call).await,
            "system.restart" => self.shut_down(call, true).await,
            "system.shutdown" => self.shut_down(call, false).await,
            "system.status" => self.status(call).await,
            "system.time" => Ok(clock(call)),
            "system.calculate" => calculate(call),
            action => {
                let texts = synordel_action_kit::Texts::new(call.locale);
                Err(Failure::failed(texts.problem_unknown(action)))
            }
        }
    }

    // ---- settings -----------------------------------------------------------

    async fn settings(&self, call: &Call) -> Result<settings::Client, Failure> {
        let settings = self.settings.client().await;
        settings.map_err(|_| Failure::failed(call.texts().setting_failed()))
    }

    async fn set(&self, call: &Call, key: &str, parameter: &str) -> Result<Done, Failure> {
        let texts = call.texts();
        let failed = || Failure::failed(texts.setting_failed());
        let mut value = call.arguments.get(parameter).ok_or_else(failed)?.clone();
        let settings = self.settings(call).await?;
        // Answered in the order they are sent.
        let _ = settings.set_locale(call.locale.language.code());
        let all = settings.all().await.map_err(|_| failed())?;
        let setting = all.into_iter().find(|setting| setting.key == key);
        let setting = setting.ok_or_else(failed)?;
        if let ("system.scale", Value::Int(step @ (LARGER | SMALLER)), Value::Int(now)) =
            (call.action.as_str(), &value, &setting.value)
        {
            value = Value::Int(next_scale(*now, *step));
        }
        let choice = setting.choices.iter().find(|choice| choice.value == value);
        let label = choice.map_or_else(String::new, |choice| choice.label.clone());
        if setting.value == value {
            return Ok(Done::new(texts.setting_same(&setting.label, &label)));
        }
        settings.set(key, &value).await.map_err(|_| failed())?;
        Ok(Done {
            undo: Some(Undo::Setting {
                key: key.into(),
                old: setting.value,
                new: value,
            }),
            ..Done::new(texts.setting_done(&setting.label, &label))
        })
    }

    /// Takes a change of a setting back, unless it was changed again.
    pub async fn unset(
        &self,
        texts: &crate::Texts,
        locale: &str,
        key: &str,
        old: &Value,
        new: &Value,
    ) -> Result<(), Obstacle> {
        let failed = || Obstacle::passing(Failure::failed(texts.setting_failed()));
        let settings = self.settings.client().await.map_err(|_| failed())?;
        let _ = settings.set_locale(locale);
        let all = settings.all().await.map_err(|_| failed())?;
        let setting = all.into_iter().find(|setting| setting.key == key);
        let setting = setting.ok_or_else(failed)?;
        if setting.value != *new {
            let later = Failure::failed(texts.setting_later(&setting.label));
            return Err(Obstacle::lasting(later));
        }
        settings.set(key, old).await.map_err(|_| failed())
    }

    // ---- components ---------------------------------------------------------

    async fn label(&self, call: &Call, id: &str) -> Result<String, Failure> {
        let unavailable = || Failure::failed(call.texts().problem_components());
        let components = self.components.client().await.map_err(|_| unavailable())?;
        let _ = components.set_locale(call.locale.language.code());
        let all = components.list().await.map_err(|_| unavailable())?;
        let found = all.into_iter().find(|info| info.id == id);
        let found =
            found.ok_or_else(|| Failure::arguments(call.texts().component_restart_unknown()))?;
        Ok(call.quote(&found.label))
    }

    fn refused(&self, call: &Call, error: CallError<ComponentError>, name: &str) -> Failure {
        let texts = call.texts();
        Failure::failed(match error {
            CallError::Service(ComponentError::Unknown) => texts.component_restart_unknown().into(),
            CallError::Service(ComponentError::Denied) => texts.component_restart_denied().into(),
            CallError::Service(_) if call.action == "component.open" => texts.open_failed(name),
            CallError::Service(_) => texts.component_restart_failed(name),
            _ => texts.problem_components().to_string(),
        })
    }

    async fn open(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.arguments.text("component").unwrap_or("");
        let name = self.label(call, id).await?;
        let components = self.components.client().await;
        let components =
            components.map_err(|_| Failure::failed(call.texts().problem_components()))?;
        match components.launch(id, None, &[]).await {
            Ok(_) => Ok(Done::new(call.texts().component_open_done(&name))),
            Err(CallError::Service(ComponentError::AlreadyRunning)) => {
                Ok(Done::new(call.texts().open_running(&name)))
            }
            Err(error) => Err(self.refused(call, error, &name)),
        }
    }

    async fn restart(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.arguments.text("component").unwrap_or("");
        let name = self.label(call, id).await?;
        let components = self.components.client().await;
        let components =
            components.map_err(|_| Failure::failed(call.texts().problem_components()))?;
        match components.restart(id).await {
            Ok(()) => Ok(Done::new(call.texts().component_restart_done(&name))),
            Err(error) => Err(self.refused(call, error, &name)),
        }
    }

    async fn shut_down(&self, call: &Call, reboot: bool) -> Result<Done, Failure> {
        let texts = call.texts();
        let failed = || Failure::failed(texts.shutdown_failed());
        let components = self.components.client().await.map_err(|_| failed())?;
        components.shutdown(reboot).await.map_err(|_| failed())?;
        Ok(Done::new(match reboot {
            true => texts.restart_done(),
            false => texts.shutdown_done(),
        }))
    }

    async fn status(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let unavailable = || Failure::failed(texts.problem_components());
        let components = self.components.client().await.map_err(|_| unavailable())?;
        let _ = components.set_locale(call.locale.language.code());
        let system = components.system().await.map_err(|_| unavailable())?;
        let all = components.list().await.map_err(|_| unavailable())?;
        let about = call.arguments.text("about").unwrap_or("");
        let uptime = call.locale.duration(system.uptime_ns);
        let free = call.locale.memory(system.memory_free);
        let mut headline = match about {
            "memory" => free.clone(),
            "uptime" => uptime.clone(),
            _ => String::new(),
        };
        let mut parts = Vec::from([texts.status_running(
            uptime,
            free,
            call.locale.memory(system.memory_total),
        )]);
        // The question is answered even if the store is not there.
        let stats = async { self.storage.client().await.ok()?.stats().await.ok() };
        if let Ok(Some(stats)) = time::timeout(Duration::from_secs(1), stats).await {
            let free = stats.capacity.saturating_sub(stats.used);
            if about == "storage" {
                headline = call.locale.size(free);
            }
            parts.push(texts.status_storage(free));
        }
        let failed: Vec<String> = all
            .iter()
            .filter(|info| info.state == State::Failed)
            .map(|info| call.quote(&info.label))
            .collect();
        parts.push(match failed.len() {
            0 => texts.status_healthy().into(),
            count => texts.status_failed(count as i64, join(&failed, call.locale)),
        });
        if headline.is_empty() {
            headline = capital(parts.last().map_or("", String::as_str));
        }
        let mut summary = parts.join(", ");
        summary.push('.');
        Ok(Done {
            value: Value::Text(headline),
            ..Done::new(summary)
        })
    }
}

fn clock(call: &Call) -> Done {
    let locale = &call.locale;
    let summary = call.texts().time_done(
        locale.weekday(call.now),
        locale.date(call.now),
        locale.time(call.now),
    );
    let value = match call.arguments.text("about") {
        Some("date") => alloc::format!("{}, {}", locale.weekday(call.now), locale.date(call.now)),
        _ => locale.time(call.now),
    };
    Done {
        value: Value::Text(value),
        ..Done::new(summary)
    }
}

/// The next larger or smaller scale; the last one stays.
fn next_scale(now: i64, step: i64) -> i64 {
    let larger = SCALES.iter().find(|scale| **scale > now);
    let smaller = SCALES.iter().rev().find(|scale| **scale < now);
    let next = if step == LARGER { larger } else { smaller };
    next.copied().unwrap_or(now)
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).collect()
}

fn calculate(call: &Call) -> Result<Done, Failure> {
    let expression = call.arguments.text("expression").unwrap_or("");
    let answer = calc::calculate(expression, call.locale)
        .ok_or_else(|| Failure::failed(call.texts().calculate_failed()))?;
    let summary = call
        .texts()
        .calculate_done(&answer.question, &answer.result);
    Ok(Done {
        value: Value::Text(answer.result),
        ..Done::new(summary)
    })
}
