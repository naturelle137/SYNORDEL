//! Settings the desktop applies.

use alloc::rc::Rc;
use alloc::string::String;
use core::time::Duration;

use synordel_appkit::contracts::common::Value;
use synordel_appkit::contracts::compositor::Theme;
use synordel_appkit::contracts::compositor::shell_control::Client as Compositor;
use synordel_appkit::contracts::settings::settings::{Client as Settings, Event};
use synordel_appkit::locale;
use synordel_idl::CallError;
use synordel_rt::time::timeout;
use synordel_rt::warn;

use crate::shell::Shell;
use crate::state::Preferences;

/// The desktop starts without them if they do not come.
const PATIENCE: Duration = Duration::from_millis(1500);
const LOCALE: &str = "general.locale";
/// Tells components of another time zone, see `synordel_appkit::locale`.
const UTC: &str = "-u-tz-utc";

impl Preferences {
    /// Takes over a setting; false if the desktop does not care.
    pub fn apply(&mut self, key: &str, value: &Value) -> bool {
        match (key, value) {
            ("appearance.theme", Value::Text(theme)) => self.dark = theme != "light",
            ("appearance.scale", Value::Int(scale)) => {
                self.scale = u32::try_from(*scale).unwrap_or(100).clamp(100, 300);
            }
            ("appearance.motion", Value::Bool(motion)) => self.motion = *motion,
            (LOCALE, Value::Text(language)) => {
                let zone = if self.is_utc() { UTC } else { "" };
                self.language = String::from(language) + zone;
            }
            ("system.time_zone", Value::Text(zone)) => {
                let language = self.language.trim_end_matches(UTC);
                let zone = if zone == "UTC" { UTC } else { "" };
                self.language = String::from(language) + zone;
            }
            ("general.name", Value::Text(name)) => self.name = name.trim().into(),
            ("input.keymap", Value::Text(keymap)) => self.keymap = keymap.clone(),
            ("input.repeat_delay", Value::Int(delay)) => {
                self.repeat_delay = u32::try_from(*delay).unwrap_or(400);
            }
            ("input.repeat_rate", Value::Int(rate)) => {
                self.repeat_rate = u32::try_from(*rate).unwrap_or(30);
            }
            ("desktop.start_view", Value::Text(view)) => {
                self.start_objects = view == "object-space"
            }
            ("sound.system", Value::Bool(on)) => self.system_sounds = *on,
            _ => return false,
        }
        true
    }

    fn is_utc(&self) -> bool {
        self.language.ends_with(UTC)
    }
}

impl Shell {
    /// Reads all settings before the first picture, if the service answers.
    pub(crate) async fn prepare_preferences(&self) {
        let read = async {
            let settings = self.links.settings.client().await;
            match settings {
                Some(settings) => self.read_preferences(&settings).await,
                None => Err(CallError::Disconnected),
            }
        };
        match timeout(PATIENCE, read).await {
            Ok(Ok(())) => {}
            _ => warn!("the desktop starts without the settings"),
        }
    }

    async fn read_preferences(&self, settings: &Settings) -> Result<(), CallError> {
        let all = settings.all().await?;
        let mut preferences = self.state.borrow().preferences.clone();
        for setting in &all {
            preferences.apply(&setting.key, &setting.value);
        }
        self.take_preferences(preferences);
        Ok(())
    }

    /// A new system speaks the language it was started with from then on.
    pub(crate) async fn choose_language(&self) {
        let mut preferences = self.state.borrow().preferences.clone();
        let is_untouched = preferences.language == Preferences::default().language;
        if !self.starts_english || !is_untouched {
            return;
        }
        let english = Value::Text("en-US".into());
        preferences.apply(LOCALE, &english);
        self.take_preferences(preferences);
        let set = |settings: Settings| {
            let english = english.clone();
            async move { settings.set(LOCALE, &english).await }
        };
        if self.links.settings.call(set).await.is_err() {
            warn!("the language is not kept");
        }
    }

    /// Returns whether something is different now.
    fn take_preferences(&self, preferences: Preferences) -> bool {
        let locale = locale(&preferences.language);
        let (changed, spoke) = {
            let state = self.state.borrow();
            (state.preferences != preferences, state.locale != locale)
        };
        if changed {
            self.change(|state| {
                state.preferences = preferences;
                state.locale = locale;
            });
        }
        if spoke {
            self.state.borrow_mut().locale = locale;
            self.language.notify();
            self.watch.notify();
        }
        changed
    }

    pub(crate) async fn follow_preferences(self: Rc<Self>) {
        let settings = self.links.settings.clone();
        settings
            .serve(|settings| {
                let shell = self.clone();
                async move {
                    let mut events = settings.events();
                    if shell.read_preferences(&settings).await.is_err() {
                        return;
                    }
                    shell.push().await;
                    while let Some(event) = events.next().await {
                        let Event::Changed { key, value } = event;
                        let mut preferences = shell.state.borrow().preferences.clone();
                        if preferences.apply(&key, &value) && shell.take_preferences(preferences) {
                            shell.push().await;
                        }
                    }
                }
            })
            .await;
    }

    async fn push(&self) {
        if let Some(compositor) = self.links.desktop.client().await {
            self.push_preferences(&compositor).await;
        }
    }

    /// Tells the compositor, which tells all components.
    pub(crate) async fn push_preferences(&self, compositor: &Compositor) {
        let preferences = self.state.borrow().preferences.clone();
        let Preferences {
            dark,
            scale,
            motion,
            language,
            keymap,
            repeat_delay,
            repeat_rate,
            ..
        } = &preferences;
        let theme = if *dark { Theme::Dark } else { Theme::Light };
        let told = async {
            compositor.set_theme(theme).await?;
            compositor.set_motion(*motion).await?;
            compositor.set_locale(language, keymap).await?;
            Ok::<(), CallError>(())
        };
        let refused = [
            // Without a connection it is told with the next one.
            told.await.is_err_and(|error| !error.is_disconnected()),
            compositor.set_scale(*scale).await.is_err(),
            compositor
                .set_key_repeat(*repeat_delay, *repeat_rate)
                .await
                .is_err(),
        ];
        if refused.contains(&true) && !compositor.as_ref().is_disconnected() {
            warn!("the compositor refuses a setting: {preferences:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_become_preferences() {
        let mut p = Preferences::default();
        let text = |text: &str| Value::Text(text.into());
        assert!(p.apply("appearance.theme", &text("light")) && !p.dark);
        assert!(p.apply("appearance.scale", &Value::Int(5000)) && p.scale == 300);
        assert!(p.apply("system.time_zone", &text("UTC")));
        assert!(p.apply("general.locale", &text("en-US")));
        assert_eq!(p.language, "en-US-u-tz-utc");
        assert!(p.apply("system.time_zone", &text("Europe/Berlin")));
        assert_eq!(p.language, "en-US");
        assert!(p.apply("general.name", &text(" Ada ")) && p.name == "Ada");
        assert!(!p.system_sounds);
        assert!(p.apply("sound.system", &Value::Bool(true)) && p.system_sounds);
        assert!(!p.apply("intelligence.enabled", &Value::Bool(true)));
        // A value of another type changes nothing.
        assert!(!p.apply("appearance.motion", &text("no")) && p.motion);
    }
}
