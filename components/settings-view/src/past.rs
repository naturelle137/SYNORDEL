//! What a version of the configuration says. The settings service writes one
//! line for each value that is not the default: `appearance.theme = "light"`.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::Value;
use synordel_appkit::contracts::settings::settings::Setting;

fn value(text: &str) -> Option<Value> {
    match text {
        "true" => return Some(Value::Bool(true)),
        "false" => return Some(Value::Bool(false)),
        _ => {}
    }
    if let Ok(number) = text.parse() {
        return Some(Value::Int(number));
    }
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut characters = inner.chars();
    while let Some(c) = characters.next() {
        out.push(match c {
            '\\' => characters.next()?,
            c => c,
        });
    }
    Some(Value::Text(out))
}

/// The setting as it was in the version with this `content`.
fn then(content: &str, setting: &Setting) -> Value {
    let lines = content.lines().filter_map(|line| line.split_once('='));
    let mut found = lines.filter(|(key, _)| key.trim() == setting.key);
    let found = found.next_back().and_then(|(_, text)| value(text.trim()));
    found.unwrap_or_else(|| setting.default.clone())
}

/// Settings that were different, with the value of then.
pub fn differences(content: &str, settings: &[Setting]) -> Vec<(Setting, Value)> {
    let all = settings
        .iter()
        .map(|setting| (setting, then(content, setting)));
    all.filter(|(setting, then)| setting.value != *then)
        .map(|(setting, then)| (setting.clone(), then))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_version_is_compared() {
        let setting = |key: &str, value: Value, default: Value| Setting {
            key: key.into(),
            value,
            default,
            ..Setting::default()
        };
        let text = |text: &str| Value::Text(text.into());
        let settings = [
            setting("appearance.theme", text("light"), text("dark")),
            setting("appearance.scale", Value::Int(150), Value::Int(100)),
            setting("general.name", text("Ada \"L\""), text("")),
            setting("appearance.motion", Value::Bool(true), Value::Bool(true)),
        ];
        let content = "synordel configuration 1\nappearance.scale = 150\nappearance.motion = false\ngeneral.name = \"Ada \\\"L\\\"\"\nnonsense\n";
        let found = differences(content, &settings);
        let found: Vec<_> = found
            .iter()
            .map(|(s, v)| (s.key.as_str(), v.clone()))
            .collect();
        assert_eq!(
            found,
            [
                ("appearance.theme", text("dark")),
                ("appearance.motion", Value::Bool(false))
            ]
        );
    }
}
