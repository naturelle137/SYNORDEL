//! What can come next: suggestions and the meaning of the current argument.
//! The place of writing is the end of the line.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::{ActionDescriptor, Parameter};
use synordel_appkit::contracts::common::ValueType;
use synordel_i18n::Locale;

use crate::commands::{BUILTINS, Builtin, is_called, spoken, suggestions};
use crate::data::{Column, Data, OPERATORS};
use crate::language::{Span, Token, TokenKind, quote, tokens};
use crate::run::{Session, takes_unnamed};
use crate::texts::Texts;

/// Suggestions shown at once.
pub const MOST: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    /// Takes the place of `Completion::replace`.
    pub insert: String,
    /// Shown in the list.
    pub label: String,
    pub detail: String,
    pub icon: String,
}

/// The command that is being written and the parameter at the end.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub command: Rc<ActionDescriptor>,
    pub parameter: Option<usize>,
}

/// Objects whose names would help; they come from the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub kinds: Vec<String>,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Completion {
    pub replace: Span,
    pub suggestions: Vec<Suggestion>,
    pub hint: Option<Hint>,
    pub wanted: Option<Wanted>,
}

struct Completer<'a> {
    line: &'a str,
    session: &'a Session,
    actions: &'a [ActionDescriptor],
    locale: Locale,
}

/// Commands of the line up to the one being written.
fn segments(tokens: &[Token]) -> Vec<&[Token]> {
    tokens.split(|token| token.kind == TokenKind::Bar).collect()
}

/// Leaves out `name =` and `preview` in front of the first command.
fn without_front(mut segment: &[Token]) -> &[Token] {
    if let [_, equals, rest @ ..] = segment
        && equals.kind == TokenKind::Equals
    {
        segment = rest;
    }
    if let [first, rest @ ..] = segment
        && crate::language::PREVIEW.contains(&first.text.to_lowercase().as_str())
        && !rest.is_empty()
    {
        segment = rest;
    }
    segment
}

/// Where the end of the line stands inside of a command.
struct Place<'a> {
    /// Text that has been written of the current value.
    partial: &'a str,
    replace: Span,
    /// Name in front of the value.
    label: Option<&'a str>,
    /// Arguments without a name before this one.
    before: usize,
}

fn place<'a>(line: &str, arguments: &'a [Token]) -> Place<'a> {
    let end = line.len()..line.len();
    let mut place = Place {
        partial: "",
        replace: end.clone(),
        label: None,
        before: 0,
    };
    let mut index = 0;
    while let Some(token) = arguments.get(index) {
        index += 1;
        let label = (token.kind == TokenKind::Label).then_some(token.text.as_str());
        let mut last = token;
        if label.is_some() {
            match arguments.get(index) {
                Some(value) => {
                    index += 1;
                    last = value;
                }
                // `kind:` waits for its value, also after a space.
                None => {
                    place.label = label;
                    return place;
                }
            }
        }
        // The values of a list are one argument.
        while let Some(comma) = arguments.get(index).filter(|t| t.kind == TokenKind::Comma) {
            index += 1;
            let Some(value) = arguments.get(index) else {
                place.label = label;
                place.replace = comma.span.end..comma.span.end;
                return place;
            };
            index += 1;
            last = value;
        }
        let is_open = matches!(last.kind, TokenKind::Text { closed: false });
        let is_last = arguments.len() == index;
        if is_last && (last.span.end == line.len() || is_open) {
            place.label = label;
            place.partial = &last.text;
            place.replace = last.span.clone();
            return place;
        }
        place.before += usize::from(label.is_none());
    }
    place
}

/// How well a text fits what was written: 0 = begins with it.
fn rank(text: &str, partial: &str) -> Option<usize> {
    let text = text.to_lowercase();
    if text.starts_with(partial) {
        return Some(0);
    }
    // Later words of a name, and the part behind the dot.
    let inside = text
        .match_indices(partial)
        .any(|(at, _)| text[..at].ends_with(|c: char| !c.is_alphanumeric()));
    if inside {
        return Some(1);
    }
    (partial.chars().count() >= 3 && text.contains(partial)).then_some(2)
}

fn best(partial: &str, candidates: impl Iterator<Item = (Suggestion, String)>) -> Vec<Suggestion> {
    let partial = partial.to_lowercase();
    let mut found: Vec<(usize, Suggestion)> = candidates
        .filter_map(|(suggestion, words)| {
            let by_name = rank(&suggestion.label, &partial);
            // Words of the user's language lead to the command, too.
            let by_words = rank(&words, &partial).map(|rank| rank + 1);
            let rank = by_name.into_iter().chain(by_words).min()?;
            Some((rank, suggestion))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.truncate(MOST);
    found
        .into_iter()
        .map(|(_, suggestion)| suggestion)
        .collect()
}

impl Completer<'_> {
    fn descriptor(&self, name: &str) -> Option<ActionDescriptor> {
        let name = name.to_lowercase();
        if let Some(builtin) = Builtin::parse(&name) {
            return Some(builtin.describe(self.locale));
        }
        self.actions
            .iter()
            .find(|action| action.id == name)
            .cloned()
    }

    /// Columns of what comes out of these commands, as far as that is known
    /// without running them.
    fn columns(&self, segments: &[&[Token]]) -> Vec<Column> {
        let mut columns = Vec::new();
        for (index, segment) in segments.iter().enumerate() {
            let segment = if index == 0 {
                without_front(segment)
            } else {
                segment
            };
            let Some(first) = segment.first() else {
                continue;
            };
            if first.kind == TokenKind::Variable {
                columns = match self.session.variable(&first.text) {
                    Some(Data::Table(table)) => table.columns.to_vec(),
                    _ => Vec::new(),
                };
                continue;
            }
            match Builtin::parse(&first.text.to_lowercase()) {
                Some(builtin) if builtin.keeps_columns() => {}
                Some(Builtin::Select) => {
                    let chosen: Vec<&str> = segment[1..].iter().map(|t| t.text.as_str()).collect();
                    columns.retain(|column: &Column| chosen.contains(&column.name));
                }
                Some(builtin) => columns = builtin.columns(self.locale),
                // Actions give objects on.
                None => columns = Builtin::Objects.columns(self.locale),
            }
        }
        columns
    }

    fn commands(&self, partial: &str, first: bool) -> Vec<Suggestion> {
        let own = BUILTINS.iter().filter_map(|(english, german, builtin)| {
            if first == builtin.needs_input() {
                return None;
            }
            let descriptor = builtin.describe(self.locale);
            let name = spoken(english, german, partial, self.locale);
            let suggestion = Suggestion {
                insert: alloc::format!("{name} "),
                label: name.into(),
                detail: descriptor.description,
                icon: descriptor.icon,
            };
            Some((suggestion, alloc::format!("{english} {german}")))
        });
        let takes_object = |action: &&ActionDescriptor| {
            let mut parameters = action.parameters.iter();
            first || parameters.any(|p| p.required && p.r#type == ValueType::Object)
        };
        let actions = self.actions.iter().filter(takes_object).map(|action| {
            let suggestion = Suggestion {
                insert: alloc::format!("{} ", action.id),
                label: action.id.clone(),
                detail: action.label.clone(),
                icon: action.icon.clone(),
            };
            (suggestion, action.label.clone())
        });
        let preview = first.then(|| {
            let t = Texts::new(self.locale);
            let [english, german] = crate::language::PREVIEW;
            let name = spoken(english, german, partial, self.locale);
            let suggestion = Suggestion {
                insert: alloc::format!("{name} "),
                label: name.into(),
                detail: t.command_preview().into(),
                icon: "view".into(),
            };
            (suggestion, alloc::format!("{english} {german}"))
        });
        best(partial, own.chain(actions).chain(preview))
    }

    fn variables(&self, partial: &str) -> Vec<Suggestion> {
        let t = Texts::new(self.locale);
        let names = self.session.variables().into_iter().map(|name| {
            let count = self.session.variable(&name).map_or(0, |data| data.count());
            let suggestion = Suggestion {
                insert: alloc::format!("${name} "),
                label: name,
                detail: t.note_rows(count as i64),
                icon: "object".into(),
            };
            (suggestion, String::new())
        });
        best(partial, names)
    }

    fn values(
        &self,
        parameter: &Parameter,
        builtin: Option<Builtin>,
        before: &[&[Token]],
        partial: &str,
    ) -> Vec<(Suggestion, String)> {
        let plain = |value: &str, detail: String, icon: &str| {
            let suggestion = Suggestion {
                insert: alloc::format!("{} ", quote(value)),
                label: value.into(),
                detail,
                icon: icon.into(),
            };
            let words = suggestion.detail.clone();
            (suggestion, words)
        };
        if builtin.and_then(Builtin::column_parameter) == Some(&parameter.name) {
            let columns = self.columns(before);
            let numbers_only = builtin == Some(Builtin::Sum);
            let columns = columns
                .iter()
                .filter(|column| !numbers_only || column.is_number());
            return columns
                .map(|c| {
                    let own = c.label.to_lowercase();
                    let name = spoken(c.name, &own, partial, self.locale);
                    let (suggestion, words) = plain(name, c.label.clone(), "list-view");
                    (suggestion, alloc::format!("{} {words}", c.name))
                })
                .collect();
        }
        match (builtin, parameter.name.as_str()) {
            (Some(Builtin::Where), "comparison") => {
                let t = Texts::new(self.locale);
                let words = [
                    t.operator_is(),
                    t.operator_is_not(),
                    t.operator_less(),
                    t.operator_more(),
                    t.operator_at_most(),
                    t.operator_at_least(),
                    t.operator_contains(),
                ];
                let operators = OPERATORS.iter().zip(words).map(|((name, _), word)| {
                    let suggestion = Suggestion {
                        insert: alloc::format!("{name} "),
                        label: (*name).into(),
                        detail: word.into(),
                        icon: "discovery".into(),
                    };
                    (suggestion, String::from(word))
                });
                operators.collect()
            }
            (Some(Builtin::Help), _) => {
                let own = BUILTINS.iter().map(|(name, german, _)| {
                    let shown = spoken(name, german, partial, self.locale);
                    let other = if shown == *name { german } else { name };
                    plain(shown, (*other).into(), "info")
                });
                let actions = self
                    .actions
                    .iter()
                    .map(|a| plain(&a.id, a.label.clone(), &a.icon));
                own.chain(actions).collect()
            }
            _ => {
                let known = suggestions(parameter, self.locale);
                known
                    .into_iter()
                    .map(|(value, detail)| plain(&value, detail, "chevron-right"))
                    .collect()
            }
        }
    }

    /// Parameter the value at the end belongs to.
    fn parameter(
        &self,
        descriptor: &ActionDescriptor,
        place: &Place<'_>,
        arguments: &[Token],
        piped: bool,
    ) -> Option<usize> {
        let parameters = &descriptor.parameters;
        if let Some(label) = place.label {
            return parameters
                .iter()
                .position(|parameter| is_called(parameter, label));
        }
        let is_named = |parameter: &Parameter| {
            let mut labels = arguments
                .iter()
                .filter(|token| token.kind == TokenKind::Label);
            labels.any(|label| is_called(parameter, &label.text))
        };
        // The object that comes through the chain is not asked for.
        let mut skip = piped;
        let open: Vec<usize> = (0..parameters.len())
            .filter(|&index| {
                let parameter = &parameters[index];
                let given = skip && parameter.required && parameter.r#type == ValueType::Object;
                skip &= !given;
                let unnamed = index == 0 || takes_unnamed(parameter, None);
                !given && unnamed && !is_named(parameter)
            })
            .collect();
        let last = open.last().copied().filter(|&index| parameters[index].many);
        open.get(place.before).copied().or(last)
    }

    fn complete(&self, objects: &[String]) -> Completion {
        let all = tokens(self.line);
        let segments = segments(&all);
        let Some((current, before)) = segments.split_last() else {
            return Completion::default();
        };
        let first = before.is_empty();
        let current = if first {
            without_front(current)
        } else {
            current
        };
        let end = self.line.len()..self.line.len();
        let writes = |token: &Token| token.span.end == self.line.len();

        // The name of the command.
        let name = match current {
            [] => {
                return Completion {
                    replace: end,
                    suggestions: match self.line.trim().is_empty() {
                        // An empty line is no question.
                        true => Vec::new(),
                        false => self.commands("", first),
                    },
                    ..Completion::default()
                };
            }
            [token] if writes(token) && token.kind == TokenKind::Word => {
                return Completion {
                    replace: token.span.clone(),
                    suggestions: self.commands(&token.text, first),
                    hint: self.descriptor(&token.text).map(|command| Hint {
                        command: Rc::new(command),
                        parameter: None,
                    }),
                    wanted: None,
                };
            }
            [token, ..] => token,
        };
        if let Some(variable) = current
            .last()
            .filter(|t| t.kind == TokenKind::Variable && writes(t))
        {
            return Completion {
                replace: variable.span.clone(),
                suggestions: self.variables(&variable.text),
                ..Completion::default()
            };
        }
        let Some(descriptor) = self.descriptor(&name.text) else {
            return Completion::default();
        };
        let builtin = Builtin::parse(&name.text.to_lowercase());
        let arguments = &current[1..];
        let place = place(self.line, arguments);
        let index = self.parameter(&descriptor, &place, arguments, !first && builtin.is_none());
        let mut candidates = Vec::new();
        let mut wanted = None;
        if let Some(parameter) = index.map(|index| &descriptor.parameters[index]) {
            candidates = self.values(parameter, builtin, before, place.partial);
            if parameter.r#type == ValueType::Object {
                wanted = Some(Wanted {
                    kinds: parameter.kinds.clone(),
                    text: place.partial.into(),
                });
                candidates.extend(objects.iter().map(|name| {
                    let suggestion = Suggestion {
                        insert: alloc::format!("{} ", quote(name)),
                        label: name.clone(),
                        detail: String::new(),
                        icon: "object".into(),
                    };
                    (suggestion, String::new())
                }));
            }
        }
        // Names of parameters that can still follow, those needed first.
        if place.label.is_none() {
            let given = |parameter: &Parameter| {
                let mut labels = arguments
                    .iter()
                    .filter(|token| token.kind == TokenKind::Label);
                labels.any(|label| is_called(parameter, &label.text))
            };
            let open = descriptor
                .parameters
                .iter()
                .enumerate()
                .filter(|(at, parameter)| {
                    !given(parameter) && (Some(*at) == index || !parameter.required)
                });
            candidates.extend(open.map(|(_, parameter)| {
                let own = parameter.label.to_lowercase();
                let name = spoken(&parameter.name, &own, place.partial, self.locale);
                let suggestion = Suggestion {
                    insert: alloc::format!("{name}:"),
                    label: alloc::format!("{name}:"),
                    detail: parameter.label.clone(),
                    icon: "chevron-right".into(),
                };
                let words = alloc::format!("{} {}", parameter.name, parameter.label);
                (suggestion, words)
            }));
        }
        Completion {
            replace: place.replace.clone(),
            suggestions: best(place.partial, candidates.into_iter()),
            hint: Some(Hint {
                command: Rc::new(descriptor),
                parameter: index,
            }),
            wanted,
        }
    }
}

/// Completes `line` at its end. `objects` are the names the store has found
/// for an earlier [`Completion::wanted`].
pub fn complete(
    line: &str,
    session: &Session,
    actions: &[ActionDescriptor],
    objects: &[String],
    locale: Locale,
) -> Completion {
    let completer = Completer {
        line,
        session,
        actions,
        locale,
    };
    completer.complete(objects)
}

/// The line after a suggestion was taken.
pub fn accept(line: &str, completion: &Completion, suggestion: &Suggestion) -> String {
    let start = completion.replace.start.min(line.len());
    let mut text = String::from(&line[..start]);
    text.push_str(&suggestion.insert);
    text
}
