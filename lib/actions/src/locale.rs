use core::time::Duration;

use synordel_contracts::common::Value;
use synordel_contracts::settings::Settings;
use synordel_contracts::settings::settings::Event;
use synordel_i18n::{Locale, Zone};
use synordel_rt::{Service, time};

/// Language and time zone before the settings are known.
pub const DEFAULT_LOCALE: Locale =
    Locale::new(synordel_i18n::Language::German).zone(Zone::CentralEurope);

/// Tells `changed` the language and time zone of the user, now and whenever
/// they change. Ends only if the manifest has no settings for this component.
pub async fn follow_locale(settings: &Service<Settings>, changed: impl Fn(Locale)) {
    loop {
        let Ok(settings) = settings.available().await else {
            return;
        };
        let mut events = settings.events();
        loop {
            let mut locale = DEFAULT_LOCALE;
            if let Ok(Value::Text(tag)) = settings.get("general.locale").await {
                locale = Locale::from_tag(&tag).zone(locale.zone);
            }
            if let Ok(Value::Text(zone)) = settings.get("system.time_zone").await
                && zone == "UTC"
            {
                locale = locale.zone(Zone::Utc);
            }
            if !settings.is_disconnected() {
                changed(locale);
            }
            let relevant = loop {
                match events.next().await {
                    Some(Event::Changed { key, .. })
                        if key == "general.locale" || key == "system.time_zone" =>
                    {
                        break true;
                    }
                    Some(_) => {}
                    None => break false,
                }
            };
            if !relevant {
                break;
            }
        }
        time::sleep(Duration::from_millis(50)).await;
    }
}
