//! What can be set: keys, defaults, allowed values and their texts.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_contracts::common::Value;
use synordel_contracts::settings::settings::{Choice, Group, Setting};
use synordel_i18n::Locale;

synordel_i18n::catalogue!(pub Texts, "i18n");

/// Longest text a user can enter.
const MAX_TEXT: usize = 64;
/// Longest list of component ids.
const MAX_NAMES: usize = 4096;

#[derive(Clone, Copy)]
enum Kind {
    Free,
    Switch,
    /// Component ids separated by commas.
    Names,
    /// Percent from 0 to 100.
    Percent,
    /// Value and label; a label of `None` is made from the number.
    Texts(&'static [(&'static str, Label)]),
    Numbers(&'static [(i64, Label)]),
}

type Label = fn(&Texts, i64) -> String;

pub struct Definition {
    pub key: &'static str,
    group: Group,
    label: fn(&Texts) -> &'static str,
    description: fn(&Texts) -> &'static str,
    kind: Kind,
    default: Initial,
}

#[derive(Clone, Copy)]
enum Initial {
    Text(&'static str),
    Number(i64),
    Switch(bool),
}

macro_rules! label {
    ($name:ident) => {
        |texts, _| texts.$name().to_string()
    };
}

const PERCENT: Label = |texts, value| texts.percent(value);

pub const ALL: &[Definition] = &[
    Definition {
        key: "general.locale",
        group: Group::General,
        label: |t| t.locale_label(),
        description: |t| t.locale_description(),
        kind: Kind::Texts(&[
            ("de-DE", |_, _| "Deutsch".to_string()),
            ("en-US", |_, _| "English".to_string()),
        ]),
        default: Initial::Text("de-DE"),
    },
    Definition {
        key: "general.name",
        group: Group::General,
        label: |t| t.name_label(),
        description: |t| t.name_description(),
        kind: Kind::Free,
        default: Initial::Text(""),
    },
    Definition {
        key: "appearance.theme",
        group: Group::Appearance,
        label: |t| t.theme_label(),
        description: |t| t.theme_description(),
        kind: Kind::Texts(&[("dark", label!(theme_dark)), ("light", label!(theme_light))]),
        default: Initial::Text("dark"),
    },
    Definition {
        key: "appearance.scale",
        group: Group::Appearance,
        label: |t| t.scale_label(),
        description: |t| t.scale_description(),
        kind: Kind::Numbers(&[
            (100, PERCENT),
            (125, PERCENT),
            (150, PERCENT),
            (175, PERCENT),
            (200, PERCENT),
            (225, PERCENT),
            (250, PERCENT),
            (275, PERCENT),
            (300, PERCENT),
        ]),
        default: Initial::Number(100),
    },
    Definition {
        key: "appearance.motion",
        group: Group::Appearance,
        label: |t| t.motion_label(),
        description: |t| t.motion_description(),
        kind: Kind::Switch,
        default: Initial::Switch(true),
    },
    Definition {
        key: "input.keymap",
        group: Group::Input,
        label: |t| t.keymap_label(),
        description: |t| t.keymap_description(),
        kind: Kind::Texts(&[("de", label!(keymap_de)), ("us", label!(keymap_us))]),
        default: Initial::Text("de"),
    },
    Definition {
        key: "input.repeat_delay",
        group: Group::Input,
        label: |t| t.delay_label(),
        description: |t| t.delay_description(),
        kind: Kind::Numbers(&[
            (250, label!(delay_short)),
            (400, label!(delay_normal)),
            (600, label!(delay_long)),
            (1000, label!(delay_very_long)),
        ]),
        default: Initial::Number(400),
    },
    Definition {
        key: "input.repeat_rate",
        group: Group::Input,
        label: |t| t.rate_label(),
        description: |t| t.rate_description(),
        kind: Kind::Numbers(&[
            (10, label!(rate_slow)),
            (30, label!(rate_normal)),
            (50, label!(rate_fast)),
        ]),
        default: Initial::Number(30),
    },
    Definition {
        key: "desktop.start_view",
        group: Group::General,
        label: |t| t.start_label(),
        description: |t| t.start_description(),
        kind: Kind::Texts(&[
            ("context", label!(start_context)),
            ("object-space", label!(start_object_space)),
        ]),
        default: Initial::Text("context"),
    },
    Definition {
        key: "intelligence.enabled",
        group: Group::Intelligence,
        label: |t| t.intelligence_label(),
        description: |t| t.intelligence_description(),
        kind: Kind::Switch,
        default: Initial::Switch(false),
    },
    Definition {
        key: "sound.volume",
        group: Group::Sound,
        label: |t| t.volume_label(),
        description: |t| t.volume_description(),
        kind: Kind::Percent,
        default: Initial::Number(70),
    },
    Definition {
        key: "sound.muted",
        group: Group::Sound,
        label: |t| t.muted_label(),
        description: |t| t.muted_description(),
        kind: Kind::Switch,
        default: Initial::Switch(false),
    },
    Definition {
        key: "sound.system",
        group: Group::Sound,
        label: |t| t.sounds_label(),
        description: |t| t.sounds_description(),
        kind: Kind::Switch,
        default: Initial::Switch(false),
    },
    Definition {
        key: "system.time_zone",
        group: Group::System,
        label: |t| t.zone_label(),
        description: |t| t.zone_description(),
        kind: Kind::Texts(&[
            ("Europe/Berlin", label!(zone_central_europe)),
            ("UTC", label!(zone_utc)),
        ]),
        default: Initial::Text("Europe/Berlin"),
    },
    Definition {
        key: "network.enabled",
        group: Group::Network,
        label: |t| t.network_label(),
        description: |t| t.network_description(),
        kind: Kind::Switch,
        default: Initial::Switch(true),
    },
    // Changed in the system monitor; no control of its own on a page, but in
    // the history, so that a restored configuration says what it gives back.
    Definition {
        key: "network.blocked",
        group: Group::Network,
        label: |t| t.network_blocked_label(),
        description: |t| t.network_blocked_description(),
        kind: Kind::Names,
        default: Initial::Text(""),
    },
];

/// The volume of one component: there is one for each of them, so it is not
/// among [`ALL`].
const COMPONENT_VOLUME: Definition = Definition {
    key: COMPONENT_PREFIX,
    group: Group::Sound,
    label: |t| t.component_volume_label(),
    description: |t| t.component_volume_description(),
    kind: Kind::Percent,
    default: Initial::Number(100),
};
const COMPONENT_PREFIX: &str = "sound.volume.";
/// Longest name of a component.
const MAX_ID: usize = 32;

/// Whether `key` is the volume of a component.
pub fn is_component_volume(key: &str) -> bool {
    key.strip_prefix(COMPONENT_PREFIX).is_some_and(|id| {
        let is_name = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        !id.is_empty() && id.len() <= MAX_ID && id.bytes().all(is_name)
    })
}

pub fn find(key: &str) -> Option<&'static Definition> {
    if is_component_volume(key) {
        return Some(&COMPONENT_VOLUME);
    }
    ALL.iter().find(|definition| definition.key == key)
}

impl Definition {
    pub fn default(&self) -> Value {
        match self.default {
            Initial::Text(text) => Value::Text(text.into()),
            Initial::Number(number) => Value::Int(number),
            Initial::Switch(on) => Value::Bool(on),
        }
    }

    /// The value as it is stored, `None` if it is not allowed.
    pub fn accept(&self, value: &Value) -> Option<Value> {
        let good = match (self.kind, value) {
            (Kind::Free, Value::None) => return Some(Value::Text(String::new())),
            (Kind::Free, Value::Text(text)) => {
                let text = text.trim();
                let good = text.chars().count() <= MAX_TEXT && !text.chars().any(char::is_control);
                return good.then(|| Value::Text(text.into()));
            }
            (Kind::Names, Value::Text(text)) => {
                text.len() <= MAX_NAMES
                    && text.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_,".contains(&b)
                    })
            }
            (Kind::Switch, Value::Bool(_)) => true,
            (Kind::Percent, Value::Int(number)) => (0..=100).contains(number),
            (Kind::Texts(all), Value::Text(text)) => all.iter().any(|(v, _)| v == text),
            (Kind::Numbers(all), Value::Int(number)) => all.iter().any(|(v, _)| v == number),
            _ => false,
        };
        good.then(|| value.clone())
    }

    fn choices(&self, texts: &Texts) -> Vec<Choice> {
        let choice = |value, label| Choice { value, label };
        match self.kind {
            Kind::Free | Kind::Names | Kind::Switch | Kind::Percent => Vec::new(),
            Kind::Texts(all) => all
                .iter()
                .map(|(v, label)| choice(Value::Text((*v).into()), label(texts, 0)))
                .collect(),
            Kind::Numbers(all) => all
                .iter()
                .map(|(v, label)| choice(Value::Int(*v), label(texts, *v)))
                .collect(),
        }
    }

    pub fn describe(&self, key: &str, value: Value, locale: Locale) -> Setting {
        let texts = Texts::new(locale);
        Setting {
            key: key.into(),
            group: self.group,
            label: (self.label)(&texts).into(),
            description: (self.description)(&texts).into(),
            value,
            default: self.default(),
            choices: self.choices(&texts),
        }
    }

    /// `Design: Hell`, the message of the version in the store.
    pub fn change(&self, value: &Value, locale: Locale) -> String {
        let texts = Texts::new(locale);
        let label = (self.label)(&texts);
        let choices = self.choices(&texts);
        let chosen = choices.into_iter().find(|choice| choice.value == *value);
        let value = match (chosen, value) {
            (Some(choice), _) => choice.label,
            (None, Value::Int(number)) => texts.percent(*number),
            (None, Value::Bool(true)) => texts.on().into(),
            (None, Value::Bool(false)) => texts.off().into(),
            (None, Value::Text(text)) if !text.is_empty() => text.clone(),
            _ => texts.nothing().into(),
        };
        texts.change(label, &value)
    }
}
