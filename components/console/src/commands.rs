//! The commands of the console itself. They have the same form as actions, so
//! that help, completion and the check of arguments are the same for both.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::{ActionDescriptor, Effect, Parameter, ParameterChoice};
use synordel_appkit::contracts::common::{Value, ValueType};
use synordel_i18n::{Language, Locale};

use crate::data::{Column, Format, kinds};
use crate::texts::Texts;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Objects,
    Read,
    Versions,
    Relations,
    Components,
    Network,
    Connections,
    Log,
    Status,
    Store,
    Snapshots,
    Audit,
    Actions,
    Where,
    Sort,
    Reverse,
    Take,
    Skip,
    Select,
    Get,
    Count,
    Sum,
    Copy,
    Undo,
    Mandate,
    Variables,
    Help,
    Clear,
}

use Builtin::*;

/// Name, German name and command. Both names always work: whoever changes the
/// language keeps the habits.
pub const BUILTINS: [(&str, &str, Builtin); 28] = [
    ("objects", "objekte", Objects),
    ("read", "lesen", Read),
    ("versions", "versionen", Versions),
    ("relations", "beziehungen", Relations),
    ("components", "komponenten", Components),
    ("network", "netz", Network),
    ("connections", "verbindungen", Connections),
    ("log", "protokoll", Log),
    ("status", "zustand", Status),
    ("store", "speicher", Store),
    ("snapshots", "sicherungen", Snapshots),
    ("audit", "nachweis", Audit),
    ("actions", "aktionen", Actions),
    ("where", "wo", Where),
    ("sort", "sortiere", Sort),
    ("reverse", "umgekehrt", Reverse),
    ("take", "nimm", Take),
    ("skip", "ohne", Skip),
    ("select", "spalten", Select),
    ("get", "hole", Get),
    ("count", "anzahl", Count),
    ("sum", "summe", Sum),
    ("copy", "kopiere", Copy),
    ("undo", "zurück", Undo),
    ("mandate", "vollmacht", Mandate),
    ("variables", "variablen", Variables),
    ("help", "hilfe", Help),
    ("clear", "leeren", Clear),
];

/// Whether an argument name means this parameter: its name, or its label in the
/// language of the user (`art:` for `kind:`).
pub fn is_called(parameter: &Parameter, name: &str) -> bool {
    let name = name.to_lowercase();
    name == parameter.name || name == parameter.label.to_lowercase()
}

/// The word to offer for something with an English name and one in the language
/// of the user: the one that is being written, that of the user if both fit.
pub fn spoken<'a>(name: &'a str, own: &'a str, partial: &str, locale: Locale) -> &'a str {
    let partial = partial.to_lowercase();
    let fits = |word: &str| word.to_lowercase().starts_with(&partial);
    // A name of several words cannot be written without quotation marks.
    let usable = crate::language::is_name(own) && locale.language != Language::English;
    if usable && (fits(own) || !fits(name)) {
        own
    } else {
        name
    }
}

impl Builtin {
    pub fn parse(name: &str) -> Option<Builtin> {
        let mut all = BUILTINS.iter();
        let found = all.find(|(english, german, _)| *english == name || *german == name);
        found.map(|(_, _, builtin)| *builtin)
    }

    pub fn name(self) -> &'static str {
        let mut all = BUILTINS.iter();
        all.find(|(_, _, builtin)| *builtin == self)
            .map_or("", |(name, ..)| name)
    }

    /// Works on what the command before has found.
    pub fn needs_input(self) -> bool {
        matches!(
            self,
            Where | Sort | Reverse | Take | Skip | Select | Get | Count | Sum | Copy
        )
    }

    /// Whether the columns stay those of the command before.
    pub fn keeps_columns(self) -> bool {
        matches!(self, Where | Sort | Reverse | Take | Skip)
    }

    /// Parameter with the name of a column.
    pub fn column_parameter(self) -> Option<&'static str> {
        match self {
            Where | Sort | Get | Sum => Some("column"),
            Select => Some("columns"),
            _ => None,
        }
    }

    pub fn describe(self, locale: Locale) -> ActionDescriptor {
        let t = Texts::new(locale);
        let required = |name: &str, label: &str, kind| Parameter {
            name: name.into(),
            label: label.into(),
            r#type: kind,
            required: true,
            ..Parameter::default()
        };
        let optional = |name: &str, label: &str, kind| Parameter {
            required: false,
            ..required(name, label, kind)
        };
        let choices = |parameter: Parameter, values: &[(&str, &str)]| Parameter {
            choices: values
                .iter()
                .map(|(value, label)| ParameterChoice {
                    value: Value::Text((*value).into()),
                    label: (*label).into(),
                    words: Vec::new(),
                })
                .collect(),
            ..parameter
        };
        let object = || required("object", t.parameter_object(), ValueType::Object);
        let column = || required("column", t.parameter_column(), ValueType::Text);
        let number = || required("number", t.parameter_number(), ValueType::Int);
        let search = || optional("text", t.parameter_text(), ValueType::Text);
        let (label, icon, parameters, returns) = match self {
            Objects => (
                t.command_objects(),
                "object-space",
                Vec::from([
                    search(),
                    optional("kind", t.parameter_kind(), ValueType::Text),
                    Parameter {
                        kinds: Vec::from([String::from(COLLECTION)]),
                        ..optional("in", t.parameter_collection(), ValueType::Object)
                    },
                    optional("tag", t.parameter_tag(), ValueType::Text),
                    optional("recovery", t.parameter_recovery(), ValueType::Bool),
                ]),
                ValueType::List,
            ),
            Read => (
                t.command_read(),
                "note",
                Vec::from([object()]),
                ValueType::Text,
            ),
            Versions => (
                t.command_versions(),
                "timeline",
                Vec::from([object()]),
                ValueType::List,
            ),
            Relations => (
                t.command_relations(),
                "relation",
                Vec::from([object()]),
                ValueType::List,
            ),
            Components => (
                t.command_components(),
                "component",
                Vec::from([search()]),
                ValueType::List,
            ),
            Network => (
                t.command_network(),
                "network",
                Vec::from([search()]),
                ValueType::List,
            ),
            Connections => (
                t.command_connections(),
                "network",
                Vec::new(),
                ValueType::List,
            ),
            Log => (
                t.command_log(),
                "list-view",
                Vec::from([
                    search(),
                    optional("from", t.parameter_component(), ValueType::Text),
                    choices(
                        optional("level", t.parameter_level(), ValueType::Text),
                        &[
                            ("warnings", t.level_warnings()),
                            ("errors", t.level_errors()),
                            ("all", t.level_all()),
                        ],
                    ),
                    optional("lines", t.parameter_lines(), ValueType::Int),
                ]),
                ValueType::List,
            ),
            Status => (t.command_status(), "monitor", Vec::new(), ValueType::List),
            Store => (t.command_store(), "storage", Vec::new(), ValueType::List),
            Snapshots => (
                t.command_snapshots(),
                "snapshot",
                Vec::new(),
                ValueType::List,
            ),
            Audit => (
                t.command_audit(),
                "clock",
                Vec::from([optional("number", t.parameter_number(), ValueType::Int)]),
                ValueType::List,
            ),
            Actions => (
                t.command_actions(),
                "action",
                Vec::from([search()]),
                ValueType::List,
            ),
            Where => (
                t.command_where(),
                "discovery",
                Vec::from([
                    column(),
                    required("comparison", t.parameter_comparison(), ValueType::Text),
                    required("value", t.parameter_value(), ValueType::Text),
                ]),
                ValueType::List,
            ),
            Sort => (
                t.command_sort(),
                "arrow-down",
                Vec::from([
                    column(),
                    choices(
                        optional("order", t.parameter_order(), ValueType::Text),
                        &[("up", t.order_up()), ("down", t.order_down())],
                    ),
                ]),
                ValueType::List,
            ),
            Reverse => (t.command_reverse(), "arrow-up", Vec::new(), ValueType::List),
            Take => (
                t.command_take(),
                "chevron-right",
                Vec::from([number()]),
                ValueType::List,
            ),
            Skip => (
                t.command_skip(),
                "chevron-down",
                Vec::from([number()]),
                ValueType::List,
            ),
            Select => (
                t.command_select(),
                "list-view",
                Vec::from([Parameter {
                    many: true,
                    ..required("columns", t.parameter_columns(), ValueType::Text)
                }]),
                ValueType::List,
            ),
            Get => (
                t.command_get(),
                "object",
                Vec::from([column()]),
                ValueType::List,
            ),
            Count => (t.command_count(), "plus", Vec::new(), ValueType::Int),
            Sum => (
                t.command_sum(),
                "plus",
                Vec::from([column()]),
                ValueType::Int,
            ),
            Copy => (t.command_copy(), "attach", Vec::new(), ValueType::None),
            Undo => (t.command_undo(), "undo", Vec::new(), ValueType::None),
            Mandate => (
                t.command_mandate(),
                "delegation",
                Vec::from([
                    choices(
                        optional("effect", t.parameter_effect(), ValueType::Text),
                        &[
                            ("observe", t.mandate_observe()),
                            ("reversible", t.mandate_reversible()),
                            ("all", t.mandate_all()),
                        ],
                    ),
                    Parameter {
                        kinds: Vec::from([String::from(COLLECTION)]),
                        ..optional("in", t.parameter_collection(), ValueType::Object)
                    },
                    optional("minutes", t.parameter_minutes(), ValueType::Int),
                    optional("budget", t.parameter_budget(), ValueType::Int),
                ]),
                ValueType::None,
            ),
            Variables => (t.command_variables(), "object", Vec::new(), ValueType::List),
            Help => (
                t.command_help(),
                "info",
                Vec::from([optional("command", t.parameter_command(), ValueType::Text)]),
                ValueType::None,
            ),
            Clear => (t.command_clear(), "close", Vec::new(), ValueType::None),
        };
        ActionDescriptor {
            id: self.name().into(),
            label: label.into(),
            description: label.into(),
            icon: icon.into(),
            parameters,
            returns,
            effect: Effect::Observe,
            ..ActionDescriptor::default()
        }
    }

    /// Columns of the table this command makes, for completion and the table.
    pub fn columns(self, locale: Locale) -> Vec<Column> {
        let t = Texts::new(locale);
        let column = |name, label: &str, kind, format, width| Column {
            name,
            label: label.into(),
            kind,
            format,
            width,
            shown: true,
        };
        let hidden = |column: Column| Column {
            shown: false,
            ..column
        };
        use ValueType as V;
        let plain = Format::Plain;
        match self {
            Objects => Vec::from([
                column("name", t.column_name(), V::Text, plain, 0),
                column("kind", t.column_kind(), V::Text, Format::Kind, 120),
                column("modified", t.column_modified(), V::Time, plain, 156),
                column("size", t.column_size(), V::Int, Format::Size, 92),
                column("versions", t.column_versions(), V::Int, plain, 96),
                column("tags", t.column_tags(), V::List, plain, 140),
                hidden(column("created", t.column_created(), V::Time, plain, 156)),
                hidden(column(
                    "branch",
                    t.column_branch(),
                    V::Text,
                    Format::Branch,
                    110,
                )),
                hidden(column("recovery", t.column_recovery(), V::Bool, plain, 140)),
                hidden(column("id", t.column_id(), V::Text, plain, 290)),
            ]),
            Versions => Vec::from([
                column("time", t.column_time(), V::Time, plain, 156),
                column("author", t.column_author(), V::Text, plain, 140),
                column("message", t.column_message(), V::Text, plain, 0),
                column("branch", t.column_branch(), V::Text, Format::Branch, 110),
                column("size", t.column_size(), V::Int, Format::Size, 92),
                hidden(column("id", t.column_id(), V::Text, plain, 290)),
            ]),
            Relations => Vec::from([
                column("name", t.column_name(), V::Text, plain, 0),
                column(
                    "relation",
                    t.column_relation(),
                    V::Text,
                    Format::Relation,
                    180,
                ),
                column("kind", t.column_kind(), V::Text, Format::Kind, 120),
                column("confidence", t.column_confidence(), V::Int, plain, 100),
            ]),
            Components => Vec::from([
                column("name", t.column_name(), V::Text, plain, 0),
                column("id", t.column_id(), V::Text, plain, 120),
                column("state", t.column_state(), V::Text, Format::State, 120),
                column("memory", t.column_memory(), V::Int, Format::Memory, 96),
                column("time", t.column_cpu(), V::Int, Format::Duration, 120),
                column("restarts", t.column_restarts(), V::Int, plain, 96),
            ]),
            Network => Vec::from([
                column("name", t.column_name(), V::Text, plain, 0),
                hidden(column("id", t.column_id(), V::Text, plain, 110)),
                column("access", t.column_access(), V::Text, plain, 80),
                column("hosts", t.column_hosts(), V::Text, plain, 150),
                column("reached", t.column_reached(), V::Text, plain, 150),
                column("sent", t.column_sent(), V::Int, Format::Size, 96),
                column("received", t.column_received(), V::Int, Format::Size, 104),
                column("last", t.column_last(), V::Time, plain, 130),
                column("refused", t.column_refused(), V::Int, plain, 110),
            ]),
            Connections => Vec::from([
                column("connection", t.column_connection(), V::Int, plain, 112),
                column("id", t.column_source(), V::Text, plain, 120),
                column("host", t.column_host(), V::Text, plain, 0),
                column("port", t.column_port(), V::Int, plain, 60),
                column("sent", t.column_sent(), V::Int, Format::Size, 96),
                column("received", t.column_received(), V::Int, Format::Size, 104),
                column("since", t.column_opened(), V::Time, plain, 110),
            ]),
            Log => Vec::from([
                column("time", t.column_since(), V::Int, Format::Duration, 100),
                column("source", t.column_source(), V::Text, plain, 120),
                column("level", t.column_level(), V::Text, plain, 88),
                column("text", t.column_text(), V::Text, plain, 0),
            ]),
            Snapshots => Vec::from([
                column("name", t.column_name(), V::Text, plain, 0),
                column("time", t.column_time(), V::Time, plain, 180),
                column("generation", t.column_generation(), V::Int, plain, 110),
            ]),
            Audit => Vec::from([
                column("time", t.column_time(), V::Time, plain, 156),
                column("holder", t.column_holder(), V::Text, plain, 130),
                column("action", t.column_action(), V::Text, plain, 170),
                column("summary", t.column_summary(), V::Text, plain, 0),
                column("allowed", t.column_allowed(), V::Bool, plain, 84),
                column("undone", t.column_undone(), V::Bool, plain, 110),
            ]),
            Actions | Help => Vec::from([
                column("name", t.column_command(), V::Text, plain, 224),
                column("description", t.column_description(), V::Text, plain, 0),
                column("effect", t.column_effect(), V::Text, plain, 110),
            ]),
            Variables => Vec::from([
                column("name", t.column_name(), V::Text, plain, 160),
                column("content", t.column_content(), V::Text, plain, 0),
            ]),
            _ => Vec::new(),
        }
    }
}

pub const COLLECTION: &str = "system/collection";

/// Values the parameter of a command takes besides those it names itself.
pub fn suggestions(parameter: &Parameter, locale: Locale) -> Vec<(String, String)> {
    if parameter.name == "kind" && parameter.choices.is_empty() {
        return kinds(locale)
            .map(|(kind, name)| (kind.into(), name.into()))
            .collect();
    }
    if parameter.r#type == ValueType::Bool {
        let t = Texts::new(locale);
        return Vec::from([
            (t.word_yes().into(), String::new()),
            (t.word_no().into(), String::new()),
        ]);
    }
    let choices = parameter
        .choices
        .iter()
        .filter_map(|choice| match &choice.value {
            Value::Text(value) => Some((value.clone(), choice.label.clone())),
            Value::Int(value) => Some((alloc::format!("{value}"), choice.label.clone())),
            _ => None,
        });
    choices.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_described() {
        for language in Language::ALL {
            let locale = Locale::new(language);
            for (index, (english, german, builtin)) in BUILTINS.iter().enumerate() {
                let described = builtin.describe(locale);
                assert_eq!(described.id, *english);
                assert!(!described.description.is_empty() && !described.icon.is_empty());
                assert!(crate::language::is_name(english) && crate::language::is_name(german));
                assert_eq!(Builtin::parse(german), Some(*builtin));
                let others = &BUILTINS[..index];
                assert!(
                    !others
                        .iter()
                        .any(|(e, g, _)| e == english || g == german || g == english)
                );
                let icon = synordel_appkit::ui::gfx::Icon::named(&described.icon);
                assert!(icon.is_some(), "{}", described.icon);
            }
        }
    }
}
