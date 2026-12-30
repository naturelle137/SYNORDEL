//! Carries out a line.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_appkit::contracts::actions::{ActionDescriptor, Effect, Parameter};
use synordel_appkit::contracts::common::{ObjectId, Property, Value, ValueType};
use synordel_appkit::contracts::network::{Protocol, Target};
use synordel_appkit::contracts::storage::object_store::Place;
use synordel_appkit::contracts::storage::{ObjectInfo, Query};
use synordel_appkit::values::{kind_accepted, object_id, parse, parse_object_id};
use synordel_appkit::{LogLevel, LogLine, effect_name};
use synordel_i18n::Locale;

use crate::commands::{BUILTINS, Builtin, is_called};
use crate::data::{
    Column, Data, Fact, Format, INCOMING, Operator, Row, TAGS, Table, compare, kind_pattern,
    object_row, read_for, state_word,
};
use crate::language::{self, Command, Line, Source, Span, quote};
use crate::texts::Texts;
use crate::world::{Limits, World};

/// Why a line did not work, in one sentence, and which part is to blame.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub text: String,
    pub span: Option<Span>,
}

impl Failure {
    fn at(text: impl Into<String>, span: &Span) -> Failure {
        Failure {
            text: text.into(),
            span: Some(span.clone()),
        }
    }
}

impl From<String> for Failure {
    fn from(text: String) -> Failure {
        Failure { text, span: None }
    }
}

type Result<T> = core::result::Result<T, Failure>;

/// What an action has done or would do.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub text: String,
    pub effect: Effect,
    /// Only a preview: nothing has happened.
    pub preview: bool,
}

/// Everything a line has led to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub data: Data,
    pub reports: Vec<Report>,
    /// Tokens for undoing, in the order of the changes.
    pub undo: Vec<u64>,
    /// Tokens of an earlier line that was undone.
    pub undone: Vec<u64>,
    pub clear: bool,
    pub copy: Option<String>,
    /// A sentence of the console itself.
    pub note: Option<String>,
}

/// Language, time and actions while a line runs.
#[derive(Clone)]
pub struct Surroundings {
    pub locale: Locale,
    pub now: i64,
    pub actions: Rc<Vec<ActionDescriptor>>,
}

/// Longest text `read` shows.
const READ_LIMIT: usize = 256 * 1024;
/// Lines of the log without a wish.
const LOG_LINES: u32 = 200;
const AUDIT_ENTRIES: u32 = 50;

/// State of one console: variables and what can be undone.
pub struct Session {
    world: Rc<dyn World>,
    variables: RefCell<BTreeMap<String, Data>>,
    /// Tokens of each line that changed something.
    done: RefCell<Vec<Vec<u64>>>,
    limits: RefCell<Option<Limits>>,
}

/// Arguments of a command by the names of its parameters.
struct Bound(Vec<Property>);

impl Bound {
    fn get(&self, name: &str) -> Option<&Value> {
        self.0.iter().find(|p| p.name == name).map(|p| &p.value)
    }

    fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    fn number(&self, name: &str) -> Option<i64> {
        match self.get(name)? {
            Value::Int(number) => Some(*number),
            _ => None,
        }
    }

    fn object(&self, name: &str) -> Option<ObjectId> {
        match self.get(name)? {
            Value::Object(id) => Some(*id),
            _ => None,
        }
    }
}

struct Run<'a> {
    session: &'a Session,
    around: &'a Surroundings,
    t: Texts,
    preview: bool,
    output: Output,
}

impl Session {
    pub fn new(world: Rc<dyn World>) -> Session {
        Session {
            world,
            variables: RefCell::default(),
            done: RefCell::default(),
            limits: RefCell::new(None),
        }
    }

    pub fn world(&self) -> &Rc<dyn World> {
        &self.world
    }

    pub fn variables(&self) -> Vec<String> {
        self.variables.borrow().keys().cloned().collect()
    }

    pub fn variable(&self, name: &str) -> Option<Data> {
        self.variables.borrow().get(name).cloned()
    }

    pub fn limits(&self) -> Option<Limits> {
        self.limits.borrow().clone()
    }

    /// Undoes the changes of a line, the last one first. What cannot be undone
    /// ends it; the error then says how far it came.
    pub async fn undo(
        &self,
        tokens: &[u64],
        locale: Locale,
    ) -> core::result::Result<Vec<String>, String> {
        self.done.borrow_mut().retain(|done| done != tokens);
        let mut sentences = Vec::new();
        for token in tokens.iter().rev() {
            match self.world.undo(*token).await {
                Ok(sentence) => sentences.push(sentence),
                Err(reason) if sentences.is_empty() => return Err(reason),
                Err(reason) => {
                    let t = Texts::new(locale);
                    return Err(t.problem_partly_undone(sentences.len() as i64, reason));
                }
            }
        }
        Ok(sentences)
    }

    pub async fn run(&self, text: &str, around: &Surroundings) -> Result<Output> {
        let t = Texts::new(around.locale);
        let line = match language::parse(text) {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(Output::default()),
            Err(problem) => return Err(Failure::at(explain(problem.mistake, &t), &problem.span)),
        };
        let mut run = Run {
            session: self,
            around,
            t,
            preview: line.preview,
            output: Output::default(),
        };
        let result = run.line(&line).await;
        let output = run.output;
        // Also after a failure in the middle: what has happened can be undone.
        if !output.undo.is_empty() {
            self.done.borrow_mut().push(output.undo.clone());
        }
        match result {
            Ok(()) => Ok(output),
            Err(failure) if output.reports.is_empty() => Err(failure),
            Err(failure) => {
                let done = output.reports.len();
                Err(Failure {
                    text: t.problem_partly(done as i64, &failure.text),
                    ..failure
                })
            }
        }
    }
}

/// A mistake in the form of a line as a sentence.
pub(crate) fn explain(mistake: language::Mistake, t: &Texts) -> &'static str {
    use language::Mistake;
    match mistake {
        Mistake::OpenQuote => t.mistake_open_quote(),
        Mistake::NoCommand => t.mistake_no_command(),
        Mistake::NoValue => t.mistake_no_value(),
        Mistake::NoVariable => t.mistake_no_variable(),
        Mistake::NotAName => t.mistake_not_a_name(),
    }
}

/// The names most like `name`, for "did you mean".
pub fn similar<'a>(name: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let distance = |other: &str| {
        let other: Vec<char> = other.to_lowercase().chars().collect();
        let mut row: Vec<usize> = (0..=other.len()).collect();
        for (i, a) in name.iter().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, b) in other.iter().enumerate() {
                let replaced = diagonal + usize::from(a != b);
                diagonal = row[j + 1];
                row[j + 1] = replaced.min(row[j] + 1).min(diagonal + 1);
            }
        }
        row[other.len()]
    };
    let best = names.map(|other| (distance(other), other)).min()?;
    (best.0 <= 1 + name.len() / 4).then_some(best.1)
}

/// A value as it was written, for errors and names.
fn written(value: &language::Value) -> String {
    match value {
        language::Value::Word(text) | language::Value::Text(text) => text.clone(),
        language::Value::Variable(name) => alloc::format!("${name}"),
        language::Value::List(_, source) => source.clone(),
    }
}

impl Run<'_> {
    async fn line(&mut self, line: &Line) -> Result<()> {
        let mut data = match &line.source {
            Source::None => Data::Nothing,
            Source::Variable(name, span) => self.variable(name, span)?,
        };
        // Tables that an action has worked on are not shown again.
        let mut passed = false;
        for (index, command) in line.commands.iter().enumerate() {
            let first = index == 0 && line.source == Source::None;
            (data, passed) = self.command(command, data, first).await?;
        }
        if let Some((name, _)) = &line.assign {
            let text = self.t.note_assigned(data.count() as i64, name);
            self.output.note = Some(text);
            let mut variables = self.session.variables.borrow_mut();
            variables.insert(name.clone(), data);
            return Ok(());
        }
        if !passed {
            self.output.data = data;
        }
        Ok(())
    }

    fn variable(&self, name: &str, span: &Span) -> Result<Data> {
        let variables = self.session.variables.borrow();
        variables
            .get(name)
            .cloned()
            .ok_or_else(|| Failure::at(self.t.problem_unknown_variable(name), span))
    }

    /// Returns what the command gives on, and whether that is only its input.
    async fn command(
        &mut self,
        command: &Command,
        input: Data,
        first: bool,
    ) -> Result<(Data, bool)> {
        let name = command.name.as_str();
        if let Some(builtin) = Builtin::parse(name) {
            if builtin.needs_input() && first {
                let text = self.t.problem_needs_input(name);
                return Err(Failure::at(text, &command.name_span));
            }
            let descriptor = builtin.describe(self.around.locale);
            // The commands for tables read their arguments themselves.
            if builtin == Builtin::Where {
                return Ok((self.filter(command, input)?, false));
            }
            if piped_parameter(&descriptor.parameters, command, &input).is_some()
                && input.count() == 0
            {
                self.output.note = Some(self.t.note_nothing_to_do().into());
                return Ok((Data::Nothing, false));
            }
            let mut bound = self.bind(&descriptor, command, &input).await?;
            self.only_one(&descriptor, &mut bound, command)?;
            return Ok((self.builtin(builtin, command, bound, input).await?, false));
        }
        let actions = self.around.actions.clone();
        let Some(action) = actions.iter().find(|action| action.id == name) else {
            let names = BUILTINS
                .iter()
                .flat_map(|(english, german, _)| [*english, *german]);
            let known = names.chain(actions.iter().map(|action| action.id.as_str()));
            let text = match similar(name, known) {
                Some(other) => self.t.problem_similar_command(name, other),
                None => self.t.problem_unknown_command(name),
            };
            return Err(Failure::at(text, &command.name_span));
        };
        self.action(action, command, input).await
    }

    // ---- arguments --------------------------------------------------------

    /// Gives every argument to its parameter and turns it into its type.
    async fn bind(
        &mut self,
        descriptor: &ActionDescriptor,
        command: &Command,
        input: &Data,
    ) -> Result<Bound> {
        let mut bound: Vec<Property> = Vec::new();
        let parameters = &descriptor.parameters;
        // What comes through the chain answers the first question it fits.
        let piped = piped_parameter(parameters, command, input);
        let mut open: Vec<&Parameter> = parameters
            .iter()
            .filter(|parameter| {
                let named = |argument: &language::Argument| {
                    argument
                        .name
                        .as_ref()
                        .is_some_and(|(name, _)| is_called(parameter, name))
                };
                piped != Some(parameter.name.as_str()) && !command.arguments.iter().any(named)
            })
            .collect();
        for (index, argument) in command.arguments.iter().enumerate() {
            let parameter = match &argument.name {
                Some((name, span)) => {
                    let found = parameters.iter().find(|p| is_called(p, name));
                    let Some(parameter) = found else {
                        let known: Vec<&str> = parameters.iter().map(|p| p.name.as_str()).collect();
                        let text = self.t.problem_unknown_parameter(name, known.join(", "));
                        return Err(Failure::at(text, span));
                    };
                    parameter
                }
                None => {
                    let word = written(&argument.value);
                    let next = open.iter().position(|parameter| {
                        let is_first = core::ptr::eq(*parameter, &parameters[0]);
                        is_first || takes_unnamed(parameter, Some(&word))
                    });
                    let Some(parameter) = next.map(|index| open.remove(index)) else {
                        // Further words belong to the last text.
                        if self.append(&mut bound, parameters, command, index) {
                            continue;
                        }
                        let text = self.t.problem_too_many(written(&argument.value));
                        return Err(Failure::at(text, &argument.span));
                    };
                    parameter
                }
            };
            let value = self
                .value(parameter, &argument.value, &argument.span)
                .await?;
            let before = bound
                .iter_mut()
                .find(|property| property.name == parameter.name);
            match (before, parameter.many) {
                (None, _) => bound.push(Property {
                    name: parameter.name.clone(),
                    value,
                }),
                (Some(before), true) => before.value = join(before.value.clone(), value),
                (Some(_), false) => {
                    let text = self.t.problem_twice(&parameter.name);
                    return Err(Failure::at(text, &argument.span));
                }
            }
        }
        if let Some(name) = piped {
            let value = input.to_value();
            bound.push(Property {
                name: name.into(),
                value,
            });
        }
        let missing = parameters.iter().find(|parameter| {
            parameter.required && !bound.iter().any(|property| property.name == parameter.name)
        });
        if let Some(missing) = missing {
            let text = self.t.problem_missing(&missing.label, &missing.name);
            return Err(Failure::at(text, &command.name_span));
        }
        Ok(Bound(bound))
    }

    /// Commands that show one object take a list only if it has one.
    fn only_one(
        &self,
        descriptor: &ActionDescriptor,
        bound: &mut Bound,
        command: &Command,
    ) -> Result<()> {
        for property in &mut bound.0 {
            let mut parameters = descriptor.parameters.iter();
            let parameter = parameters.find(|parameter| parameter.name == property.name);
            if let Value::List(values) = &property.value
                && parameter.is_some_and(|p| !p.many && p.r#type == ValueType::Object)
            {
                if values.len() != 1 {
                    let text = self.t.problem_only_one(&command.name, values.len() as i64);
                    return Err(Failure::at(text, &command.name_span));
                }
                property.value = values[0].clone();
            }
        }
        Ok(())
    }

    /// Adds a word without a name to the text that came just before it:
    /// `objects reise lissabon`.
    fn append(
        &self,
        bound: &mut [Property],
        parameters: &[Parameter],
        command: &Command,
        index: usize,
    ) -> bool {
        let is_word = |argument: &language::Argument| {
            argument.name.is_none() && !matches!(argument.value, language::Value::Variable(_))
        };
        if index == 0
            || !is_word(&command.arguments[index])
            || !is_word(&command.arguments[index - 1])
        {
            return false;
        }
        let Some(last) = bound.last_mut() else {
            return false;
        };
        let is_free = parameters
            .iter()
            .any(|p| p.name == last.name && p.r#type == ValueType::Text && p.choices.is_empty());
        let Value::Text(text) = &mut last.value else {
            return false;
        };
        if is_free {
            text.push(' ');
            text.push_str(&written(&command.arguments[index].value));
        }
        is_free
    }

    async fn value(
        &mut self,
        parameter: &Parameter,
        value: &language::Value,
        span: &Span,
    ) -> Result<Value> {
        match value {
            language::Value::Variable(name) => {
                let data = self.variable(name, span)?;
                let value = data.to_value();
                if data.count() == 0 {
                    return Err(Failure::at(self.t.note_assigned(0, name), span));
                }
                self.fits(parameter, &value, name, span)?;
                Ok(value)
            }
            language::Value::List(items, source) => {
                if parameter.many || parameter.r#type == ValueType::List {
                    let mut values = Vec::new();
                    for item in items {
                        let item = alloc::boxed::Box::pin(self.value(parameter, item, span));
                        values.push(item.await?);
                    }
                    return Ok(Value::List(values));
                }
                // `1,5` is a number and `a,b` a text where those are wanted.
                self.word(parameter, source, false, span).await
            }
            language::Value::Word(word) => self.word(parameter, word, false, span).await,
            language::Value::Text(text) => self.word(parameter, text, true, span).await,
        }
    }

    /// Whether the content of a variable has the type of the parameter.
    fn fits(&self, parameter: &Parameter, value: &Value, name: &str, span: &Span) -> Result<()> {
        let kind = parameter.r#type;
        let is = |value: &Value| {
            kind == ValueType::None || synordel_appkit::values::type_of(value) == kind
        };
        let good = match value {
            Value::List(items) if parameter.many => !items.is_empty() && items.iter().all(is),
            value => is(value),
        };
        if good {
            return Ok(());
        }
        let text = self.t.problem_wrong_variable(name, &parameter.label);
        Err(Failure::at(text, span))
    }

    /// A word as the type of its parameter.
    async fn word(
        &mut self,
        parameter: &Parameter,
        word: &str,
        quoted: bool,
        span: &Span,
    ) -> Result<Value> {
        let (locale, now) = (self.around.locale, self.around.now);
        if !parameter.choices.is_empty() {
            let wanted = word.to_lowercase();
            let found = parameter.choices.iter().find(|choice| {
                let same = |text: &str| text.to_lowercase() == wanted;
                let own = match &choice.value {
                    Value::Text(text) => same(text),
                    value => same(&synordel_appkit::values::show(value, locale)),
                };
                own || same(&choice.label) || choice.words.iter().any(|word| same(word))
            });
            // `warnungen` for `Warnungen und Fehler`.
            let begins = |label: &str| {
                let label = label.to_lowercase();
                let rest = label.strip_prefix(&wanted);
                rest.is_some_and(|rest| rest.starts_with(' '))
            };
            let mut similar = parameter.choices.iter().filter(|c| begins(&c.label));
            let only = similar.next().filter(|_| similar.next().is_none());
            if let Some(choice) = found.or(only) {
                return Ok(choice.value.clone());
            }
            let known: Vec<String> = parameter.choices.iter().map(|c| c.label.clone()).collect();
            let text = self.t.problem_no_choice(word, known.join(", "));
            return Err(Failure::at(text, span));
        }
        match parameter.r#type {
            ValueType::Object => self.find(parameter, word, span).await.map(Value::Object),
            ValueType::Text => Ok(Value::Text(word.into())),
            // Any type: numbers are numbers unless they stand in quotes.
            ValueType::None if quoted => Ok(Value::Text(word.into())),
            ValueType::None => {
                let kinds = [ValueType::Int, ValueType::Float, ValueType::Bool];
                let found = kinds
                    .into_iter()
                    .find_map(|kind| parse(word, kind, now, locale));
                Ok(found.unwrap_or_else(|| Value::Text(word.into())))
            }
            kind => parse(word, kind, now, locale).ok_or_else(|| {
                let text = match kind {
                    ValueType::Int | ValueType::Float => self.t.problem_no_number(word),
                    ValueType::Time => self.t.problem_no_time(word),
                    ValueType::Bool => self.t.problem_no_truth().into(),
                    _ => self.t.problem_wrong_value(word, &parameter.label),
                };
                Failure::at(text, span)
            }),
        }
    }

    /// The object with this name or identity. Never guesses: an action may
    /// change it.
    async fn find(&mut self, parameter: &Parameter, name: &str, span: &Span) -> Result<ObjectId> {
        let world = self.session.world.clone();
        if let Some(id) = parse_object_id(name) {
            let object = world.object(id).await;
            return object
                .map(|object| object.id)
                .map_err(|text| Failure::at(text, span));
        }
        let query = Query {
            text: name.into(),
            kinds: parameter.kinds.clone(),
            include_recovery: true,
            limit: 100,
            ..Query::default()
        };
        let found = world
            .objects(query)
            .await
            .map_err(|text| Failure::at(text, span))?;
        let accepted = |object: &&ObjectInfo| kind_accepted(&parameter.kinds, &object.kind);
        let found: Vec<&ObjectInfo> = found.iter().filter(accepted).collect();
        let wanted = name.to_lowercase();
        let mut same: Vec<&ObjectInfo> = found
            .iter()
            .copied()
            .filter(|object| object.name.to_lowercase() == wanted)
            .collect();
        // Objects in Recovery only if there is no other.
        if same.iter().any(|object| !object.recovery) {
            same.retain(|object| !object.recovery);
        }
        match same.as_slice() {
            [object] => return Ok(object.id),
            [first, second, ..] => {
                let ids = [first, second]
                    .map(|object| object_id(&object.id))
                    .join(", ");
                let text = self.t.problem_ambiguous(same.len() as i64, name, ids);
                return Err(Failure::at(text, span));
            }
            [] => {}
        }
        if !parameter.creator.is_empty() {
            return self.create(parameter, name, span).await;
        }
        let text = match found.iter().find(|object| !object.recovery) {
            Some(other) => self.t.problem_similar_object(name, quote(&other.name)),
            None => self.t.problem_unknown_object(name),
        };
        Err(Failure::at(text, span))
    }

    /// Makes a missing collection, as the desktop does.
    async fn create(&mut self, parameter: &Parameter, name: &str, span: &Span) -> Result<ObjectId> {
        if self.preview {
            let text = self.t.problem_would_create(name);
            return Err(Failure::at(text, span));
        }
        let arguments = Vec::from([Property {
            name: "name".into(),
            value: Value::Text(name.into()),
        }]);
        let outcome = self
            .session
            .world
            .invoke(&parameter.creator, arguments)
            .await;
        let outcome = outcome.map_err(|text| Failure::at(text, span))?;
        self.output
            .undo
            .extend((outcome.undo != 0).then_some(outcome.undo));
        self.output.reports.push(Report {
            text: outcome.summary,
            effect: Effect::Reversible,
            preview: false,
        });
        match outcome.value {
            Value::Object(id) => Ok(id),
            _ => Err(Failure::at(self.t.problem_unknown_object(name), span)),
        }
    }

    // ---- actions ----------------------------------------------------------

    async fn action(
        &mut self,
        action: &ActionDescriptor,
        command: &Command,
        input: Data,
    ) -> Result<(Data, bool)> {
        let piped = piped_parameter(&action.parameters, command, &input).map(String::from);
        if let (Some(_), 0) = (&piped, input.count()) {
            self.output.note = Some(self.t.note_nothing_to_do().into());
            return Ok((input, true));
        }
        let bound = self.bind(action, command, &input).await?;
        // An action for one object runs once for each of several.
        let each = piped.filter(|name| {
            let parameter = action.parameters.iter().find(|p| p.name == *name);
            !parameter.is_some_and(|parameter| parameter.many)
        });
        let mut calls: Vec<Vec<Property>> = Vec::new();
        match each.map(|name| (bound.get(&name).cloned(), name)) {
            Some((Some(Value::List(values)), name)) => {
                for value in values {
                    let mut arguments = bound.0.clone();
                    for argument in &mut arguments {
                        if argument.name == name {
                            argument.value = value.clone();
                        }
                    }
                    calls.push(arguments);
                }
            }
            _ => calls.push(bound.0),
        }
        let world = self.session.world.clone();
        let mut values = Vec::new();
        for arguments in calls {
            if self.preview {
                let text = world.preview(&action.id, arguments).await;
                self.output.reports.push(Report {
                    text: text.map_err(|text| Failure::at(text, &command.name_span))?,
                    effect: action.effect,
                    preview: true,
                });
                continue;
            }
            let outcome = world.invoke(&action.id, arguments).await;
            let outcome = outcome.map_err(|text| Failure::at(text, &command.name_span))?;
            self.output
                .undo
                .extend((outcome.undo != 0).then_some(outcome.undo));
            if !outcome.summary.is_empty() {
                self.output.reports.push(Report {
                    text: outcome.summary,
                    effect: action.effect,
                    preview: false,
                });
            }
            if outcome.value != Value::None {
                values.push(outcome.value);
            }
        }
        if values.is_empty() {
            return Ok((input, true));
        }
        let value = match values.len() {
            1 => values.remove(0),
            _ => Value::List(values),
        };
        self.objects_of(value).await.map(|data| (data, false))
    }

    /// Objects in a result become a table of objects, tasks one of tasks.
    async fn objects_of(&self, value: Value) -> Result<Data> {
        if let Some(tasks) = task_rows(&value) {
            return self.task_table(tasks).await;
        }
        let ids: Vec<ObjectId> = match &value {
            Value::Object(id) => Vec::from([*id]),
            Value::List(items) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Object(id) => Some(*id),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let is_objects = match &value {
            Value::List(items) => !items.is_empty() && ids.len() == items.len(),
            _ => !ids.is_empty(),
        };
        if !is_objects {
            return Ok(Data::Value(value));
        }
        let mut objects = Vec::new();
        for id in ids {
            objects.push(self.session.world.object(id).await?);
        }
        Ok(self.object_table(objects))
    }

    /// No row stands for an object: what is done with a task must not happen
    /// to its whole note.
    async fn task_table(&self, tasks: Vec<(ObjectId, i64, &str)>) -> Result<Data> {
        let column = |name, label: &str, kind, width| Column {
            name,
            label: label.into(),
            kind,
            format: Format::Plain,
            width,
            shown: true,
        };
        let columns = Vec::from([
            column("note", self.t.column_note(), ValueType::Text, 220),
            column("line", self.t.column_line(), ValueType::Int, 70),
            column("task", self.t.column_task(), ValueType::Text, 0),
        ]);
        let mut rows = Vec::new();
        let mut name: Option<(ObjectId, String)> = None;
        for (note, line, task) in tasks {
            // The rows of one note follow each other.
            if name.as_ref().is_none_or(|(id, _)| *id != note) {
                name = Some((note, self.session.world.object(note).await?.name));
            }
            let note = name.as_ref().map(|(_, name)| name.clone());
            let cells = [
                Value::Text(note.unwrap_or_default()),
                Value::Int(line),
                Value::Text(task.into()),
            ];
            rows.push(Row {
                cells: cells.into(),
                object: None,
            });
        }
        Ok(Data::Table(Table::new(columns, rows)))
    }

    fn object_table(&self, objects: Vec<ObjectInfo>) -> Data {
        let rows = objects
            .into_iter()
            .map(|object| object_row(Rc::new(object)));
        let columns = Builtin::Objects.columns(self.around.locale);
        Data::Table(Table::new(columns, rows.collect()))
    }

    fn table(&self, builtin: Builtin, rows: Vec<Vec<Value>>) -> Data {
        let rows = rows.into_iter().map(|cells| Row {
            cells,
            object: None,
        });
        let columns = builtin.columns(self.around.locale);
        Data::Table(Table::new(columns, rows.collect()))
    }

    /// Who may reach which hosts and what it has done there.
    async fn network(&self, bound: &Bound) -> Result<Data> {
        let search = bound.text("text").unwrap_or("").to_lowercase();
        let world = self.session.world.clone();
        let usage = world.network().await?;
        let components = world.components().await?;
        let target = |t: &Target| {
            let protocol = match t.protocol {
                Protocol::Tcp => "tcp",
                Protocol::Udp => "udp",
            };
            alloc::format!("{}:{}/{protocol}", t.host, t.port)
        };
        let list = |targets: Vec<String>| match targets.is_empty() {
            true => Value::None,
            false => Value::Text(targets.join(", ")),
        };
        let rows = usage.into_iter().filter_map(|usage| {
            let found = components.iter().find(|info| info.id == usage.component);
            let label = found.map_or(usage.component.clone(), |info| info.label.clone());
            let wanted =
                usage.component.contains(&search) || label.to_lowercase().contains(&search);
            wanted.then(|| {
                Vec::from([
                    Value::Text(label),
                    Value::Text(usage.component),
                    Value::Text(match usage.blocked {
                        true => self.t.word_taken().into(),
                        false => self.t.word_allowed().into(),
                    }),
                    list(usage.granted.iter().map(target).collect()),
                    list(usage.reached.iter().map(|r| target(&r.target)).collect()),
                    Value::Int(usage.sent as i64),
                    Value::Int(usage.received as i64),
                    match usage.last {
                        0 => Value::None,
                        last => Value::Time(last),
                    },
                    Value::Int(usage.refused_total as i64),
                ])
            })
        });
        Ok(self.table(Builtin::Network, rows.collect()))
    }

    // ---- own commands -----------------------------------------------------

    /// The table a command works on.
    fn input_table(&self, input: Data, command: &Command) -> Result<Table> {
        match input {
            Data::Table(table) => Ok(table),
            _ => {
                let text = self.t.problem_no_table(&command.name);
                Err(Failure::at(text, &command.name_span))
            }
        }
    }

    fn column(&self, table: &Table, name: &str, span: &Span) -> Result<usize> {
        table.column(name).ok_or_else(|| {
            let known: Vec<&str> = table.columns.iter().map(|column| column.name).collect();
            let text = self.t.problem_unknown_column(name, known.join(", "));
            Failure::at(text, span)
        })
    }

    /// `where size > 1MB`, also without spaces around the comparison.
    fn filter(&self, command: &Command, input: Data) -> Result<Data> {
        let table = self.input_table(input, command)?;
        let words: Vec<String> = command
            .arguments
            .iter()
            .map(|a| written(&a.value))
            .collect();
        let whole = command
            .arguments
            .first()
            .zip(command.arguments.last())
            .map_or(command.name_span.clone(), |(a, b)| a.span.start..b.span.end);
        let wrong = || Failure::at(self.t.problem_condition(), &whole);
        let joined = words.join(" ");
        let start = joined.find(['=', '!', '<', '>', '~']).ok_or_else(wrong)?;
        let rest = &joined[start..];
        let length = rest
            .find(|c| !matches!(c, '=' | '!' | '<' | '>' | '~'))
            .unwrap_or(rest.len());
        let operator = Operator::parse(&rest[..length]).ok_or_else(wrong)?;
        let (name, wanted) = (joined[..start].trim(), rest[length..].trim());
        if name.is_empty() || wanted.is_empty() {
            return Err(wrong());
        }
        let index = self.column(&table, name, &whole)?;
        let column = &table.columns[index];
        let wanted =
            read_for(wanted, column, self.around.now, self.around.locale).ok_or_else(|| {
                Failure::at(self.t.problem_wrong_value(wanted, &column.label), &whole)
            })?;
        let holds = |row: &&Row| operator.holds(&row.cells[index], &wanted, column.format);
        let rows = table.rows.iter().filter(holds).cloned().collect();
        Ok(Data::Table(table.with_rows(rows)))
    }

    async fn builtin(
        &mut self,
        builtin: Builtin,
        command: &Command,
        bound: Bound,
        input: Data,
    ) -> Result<Data> {
        let world = self.session.world.clone();
        let (t, locale) = (self.t, self.around.locale);
        let span_of = |name: &str| {
            let named = command.arguments.iter().find(|a| match &a.name {
                Some((other, _)) => other == name,
                None => true,
            });
            named.map_or(command.name_span.clone(), |argument| argument.span.clone())
        };
        let number = |name: &str| -> Result<usize> {
            let number = bound.number(name).unwrap_or(0);
            let wrong = |_| Failure::at(t.problem_no_number(number.to_string()), &span_of(name));
            usize::try_from(number).map_err(wrong)
        };
        Ok(match builtin {
            Builtin::Objects => {
                let kinds = bound.text("kind").map(|kind| kind_pattern(kind, locale));
                let tag = bound.text("tag").map(str::to_lowercase);
                let query = Query {
                    text: bound.text("text").unwrap_or("").into(),
                    kinds: kinds.into_iter().collect(),
                    collection: bound.object("in"),
                    include_recovery: bound.get("recovery") == Some(&Value::Bool(true)),
                    ..Query::default()
                };
                let mut objects = world.objects(query).await?;
                if let Some(tag) = tag {
                    let has_tag = |object: &ObjectInfo| {
                        let tags = object.properties.iter().find(|p| p.name == TAGS);
                        let same = |value: &Value| matches!(value, Value::Text(text) if text.to_lowercase() == tag);
                        tags.is_some_and(|tags| match &tags.value {
                            Value::List(items) => items.iter().any(same),
                            value => same(value),
                        })
                    };
                    objects.retain(has_tag);
                }
                self.object_table(objects)
            }
            Builtin::Read => {
                let id = bound.object("object").unwrap_or_default();
                let object = world.object(id).await?;
                if !object.kind.starts_with("text/") && !object.kind.starts_with("console/") {
                    let text = t.problem_not_a_text(&object.name);
                    return Err(Failure::at(text, &command.name_span));
                }
                let content = world.content(id, READ_LIMIT).await?;
                if object.size > content.len() as u64 {
                    self.output.note = Some(t.note_shortened().into());
                }
                Data::Text(String::from_utf8_lossy(&content).into_owned())
            }
            Builtin::Versions => {
                let id = bound.object("object").unwrap_or_default();
                let versions = world.versions(id).await?;
                let row = |version: synordel_appkit::contracts::storage::VersionInfo| {
                    let hash = version.id.hash.bytes;
                    let id: String = hash
                        .iter()
                        .take(16)
                        .map(|b| alloc::format!("{b:02x}"))
                        .collect();
                    Vec::from([
                        Value::Time(version.time),
                        Value::Text(version.author),
                        Value::Text(version.message),
                        Value::Text(version.branch),
                        Value::Int(version.size as i64),
                        Value::Text(id),
                    ])
                };
                self.table(builtin, versions.into_iter().map(row).collect())
            }
            Builtin::Relations => self.relations(&bound).await?,
            Builtin::Components => {
                let search = bound.text("text").unwrap_or("").to_lowercase();
                let components = world.components().await?;
                let rows = components
                    .into_iter()
                    .filter(|info| {
                        info.id.contains(&search) || info.label.to_lowercase().contains(&search)
                    })
                    .map(|info| {
                        Vec::from([
                            Value::Text(info.label),
                            Value::Text(info.id),
                            Value::Text(state_word(info.state).into()),
                            Value::Int(info.memory as i64),
                            Value::Int(info.cpu_ns as i64),
                            Value::Int(info.restarts.into()),
                        ])
                    });
                self.table(builtin, rows.collect())
            }
            Builtin::Network => self.network(&bound).await?,
            Builtin::Connections => {
                let rows = world.connections().await?.into_iter().map(|open| {
                    Vec::from([
                        Value::Int(open.id as i64),
                        Value::Text(open.component),
                        Value::Text(open.target.host),
                        Value::Int(open.target.port.into()),
                        Value::Int(open.sent as i64),
                        Value::Int(open.received as i64),
                        Value::Time(open.since),
                    ])
                });
                self.table(builtin, rows.collect())
            }
            Builtin::Log => {
                let lines = match bound.number("lines") {
                    Some(_) => number("lines")?.min(1000) as u32,
                    None => LOG_LINES,
                };
                self.log(&bound, lines).await?
            }
            Builtin::Status => self.status().await?,
            Builtin::Store => self.store().await?,
            Builtin::Snapshots => {
                let snapshots = world.snapshots().await?;
                let row = |s: synordel_appkit::contracts::storage::object_store::Snapshot| {
                    Vec::from([
                        Value::Text(s.name),
                        Value::Time(s.time),
                        Value::Int(s.generation as i64),
                    ])
                };
                self.table(builtin, snapshots.into_iter().map(row).collect())
            }
            Builtin::Audit => {
                let limit = match bound.number("number") {
                    Some(_) => number("number")?.min(1000) as u32,
                    None => AUDIT_ENTRIES,
                };
                let entries = world.audit(limit).await?;
                let row = |entry: synordel_appkit::contracts::actions::actions::AuditEntry| {
                    Vec::from([
                        Value::Time(entry.time),
                        Value::Text(entry.holder),
                        Value::Text(entry.action),
                        Value::Text(entry.summary),
                        Value::Bool(entry.allowed),
                        Value::Bool(entry.undone),
                    ])
                };
                self.table(builtin, entries.into_iter().map(row).collect())
            }
            Builtin::Actions => {
                let search = bound.text("text").unwrap_or("").to_lowercase();
                let actions = self.around.actions.clone();
                let matches = |action: &&ActionDescriptor| {
                    action.id.contains(&search) || action.label.to_lowercase().contains(&search)
                };
                let rows = actions.iter().filter(matches).map(|action| {
                    let text = match action.description.as_str() {
                        "" => &action.label,
                        description => description,
                    };
                    Vec::from([
                        Value::Text(action.id.clone()),
                        Value::Text(text.into()),
                        Value::Text(effect_name(action.effect, locale).into()),
                    ])
                });
                self.table(builtin, rows.collect())
            }
            // Handled before the arguments are bound.
            Builtin::Where => input,
            Builtin::Sort => {
                let table = self.input_table(input, command)?;
                let index = self.column(
                    &table,
                    bound.text("column").unwrap_or(""),
                    &span_of("column"),
                )?;
                let column = &table.columns[index];
                // The newest and the largest are what people look for.
                let down = column.kind == ValueType::Time || column.is_number();
                let ascending = bound.text("order").map_or(!down, |order| order == "up");
                Data::Table(table.sorted(index, ascending))
            }
            Builtin::Reverse => {
                let table = self.input_table(input, command)?;
                let rows = table.rows.iter().rev().cloned().collect();
                Data::Table(table.with_rows(rows))
            }
            Builtin::Take | Builtin::Skip => {
                let table = self.input_table(input, command)?;
                let count = number("number")?.min(table.rows.len());
                let rows = match builtin {
                    Builtin::Take => &table.rows[..count],
                    _ => &table.rows[count..],
                };
                Data::Table(table.with_rows(rows.to_vec()))
            }
            Builtin::Select => {
                let table = self.input_table(input, command)?;
                let names = match bound.get("columns") {
                    Some(Value::List(names)) => names.clone(),
                    Some(name) => Vec::from([name.clone()]),
                    None => Vec::new(),
                };
                let mut columns = Vec::new();
                for name in &names {
                    if let Value::Text(name) = name {
                        columns.push(self.column(&table, name, &span_of("columns"))?);
                    }
                }
                Data::Table(table.select(&columns))
            }
            Builtin::Get => {
                let name = bound.text("column").unwrap_or("");
                if let Data::Facts(facts) = &input {
                    let wanted = name.to_lowercase();
                    let mut all = facts.iter();
                    let fact = all.find(|f| f.name == wanted || f.label.to_lowercase() == wanted);
                    let known: Vec<&str> = facts.iter().map(|fact| fact.name).collect();
                    let text = t.problem_unknown_column(name, known.join(", "));
                    let fact = fact.ok_or_else(|| Failure::at(text, &span_of("column")))?;
                    return Ok(Data::Value(fact.value.clone()));
                }
                let table = self.input_table(input, command)?;
                let index = self.column(&table, name, &span_of("column"))?;
                let mut values: Vec<Value> = table
                    .rows
                    .iter()
                    .map(|row| row.cells[index].clone())
                    .collect();
                Data::Value(match values.len() {
                    1 => values.remove(0),
                    _ => Value::List(values),
                })
            }
            Builtin::Count => Data::Value(Value::Int(input.count() as i64)),
            Builtin::Sum => {
                let table = self.input_table(input, command)?;
                let index = self.column(
                    &table,
                    bound.text("column").unwrap_or(""),
                    &span_of("column"),
                )?;
                let column = &table.columns[index];
                if !column.is_number() {
                    let text = t.problem_no_sum(&column.label);
                    return Err(Failure::at(text, &span_of("column")));
                }
                let sum = table
                    .rows
                    .iter()
                    .fold(0i64, |sum, row| match &row.cells[index] {
                        Value::Int(value) => sum.saturating_add(*value),
                        _ => sum,
                    });
                let fact = Fact {
                    name: column.name,
                    label: column.label.clone(),
                    value: Value::Int(sum),
                    format: column.format,
                };
                Data::Facts(Rc::new(Vec::from([fact])))
            }
            Builtin::Copy => {
                self.output.copy = Some(input.to_text(locale, self.around.now));
                self.output.note = Some(t.note_copied(input.count() as i64));
                Data::Nothing
            }
            Builtin::Undo => {
                let last = self.session.done.borrow().last().cloned();
                let Some(tokens) = last else {
                    return Err(Failure::from(String::from(t.problem_nothing_to_undo())));
                };
                let undone = self.session.undo(&tokens, locale).await;
                self.output.undone = tokens;
                for text in undone? {
                    self.output.reports.push(Report {
                        text,
                        effect: Effect::Observe,
                        preview: false,
                    });
                }
                Data::Nothing
            }
            Builtin::Mandate => self.mandate(&bound, &number).await?,
            Builtin::Variables => {
                let variables = self.session.variables.borrow();
                let rows = variables.iter().map(|(name, data)| {
                    let content = match data {
                        Data::Table(table) => t.note_rows(table.rows.len() as i64),
                        data => {
                            let text = data.to_text(locale, self.around.now);
                            text.lines()
                                .next()
                                .unwrap_or("")
                                .chars()
                                .take(200)
                                .collect()
                        }
                    };
                    Vec::from([Value::Text(alloc::format!("${name}")), Value::Text(content)])
                });
                self.table(builtin, rows.collect())
            }
            Builtin::Help => self.help(bound.text("command"), &span_of("command"))?,
            Builtin::Clear => {
                self.output.clear = true;
                Data::Nothing
            }
        })
    }

    async fn relations(&self, bound: &Bound) -> Result<Data> {
        let world = &self.session.world;
        let id = bound.object("object").unwrap_or_default();
        let relations = world.relations(id).await?;
        let mut rows = Vec::new();
        for relation in relations {
            let outgoing = relation.source == id;
            let other = if outgoing {
                relation.target
            } else {
                relation.source
            };
            // An object that was erased meanwhile has no name any more.
            let Ok(object) = world.object(other).await else {
                continue;
            };
            let kind = match outgoing {
                true => relation.kind,
                false => alloc::format!("{INCOMING}{}", relation.kind),
            };
            rows.push(Row {
                cells: Vec::from([
                    Value::Text(object.name.clone()),
                    Value::Text(kind),
                    Value::Text(object.kind.clone()),
                    Value::Int(relation.confidence.into()),
                ]),
                object: Some(Rc::new(object)),
            });
        }
        let columns = Builtin::Relations.columns(self.around.locale);
        Ok(Data::Table(Table::new(columns, rows)))
    }

    async fn log(&self, bound: &Bound, lines: u32) -> Result<Data> {
        let level = match bound.text("level") {
            Some("errors") => LogLevel::Error,
            Some("warnings") => LogLevel::Warning,
            _ => LogLevel::Info,
        };
        let search = bound.text("text").unwrap_or("").to_lowercase();
        let from = bound.text("from").map(str::to_lowercase);
        // With a filter the wanted lines may be further back.
        let filters = !search.is_empty() || from.is_some() || level != LogLevel::Info;
        let all = self
            .session
            .world
            .log(if filters { 1000 } else { lines })
            .await?;
        let t = self.t;
        let mut rows: Vec<Vec<Value>> = all
            .iter()
            .map(|line| LogLine::parse(line))
            .filter(|line| line.level <= level)
            .filter(|line| from.as_ref().is_none_or(|from| is_from(&line.source, from)))
            .filter(|line| line.text.to_lowercase().contains(&search))
            .map(|line| {
                let level = match line.level {
                    LogLevel::Error => t.level_error(),
                    LogLevel::Warning => t.level_warning(),
                    LogLevel::Info => t.level_info(),
                };
                let time = line.time.map(|time| Value::Int(time.as_nanos() as i64));
                Vec::from([
                    time.unwrap_or_default(),
                    Value::Text(line.source),
                    Value::Text(level.into()),
                    Value::Text(line.text),
                ])
            })
            .collect();
        rows.drain(..rows.len().saturating_sub(lines as usize));
        Ok(self.table(Builtin::Log, rows))
    }

    fn fact(&self, name: &'static str, label: &str, value: Value, format: Format) -> Fact {
        Fact {
            name,
            label: label.into(),
            value,
            format,
        }
    }

    async fn status(&self) -> Result<Data> {
        let world = &self.session.world;
        let (t, locale) = (self.t, self.around.locale);
        let system = world.system().await?;
        let components = world.components().await?;
        use synordel_appkit::contracts::components::components::State;
        let running = components
            .iter()
            .filter(|c| c.state == State::Running)
            .count();
        let failed: Vec<Value> = components
            .iter()
            .filter(|c| c.state == State::Failed)
            .map(|c| Value::Text(c.label.clone()))
            .collect();
        let busy: u64 = system.cpu_busy_ns.iter().sum();
        let time = system.uptime_ns.max(1) as f64 * f64::from(system.processors.max(1));
        let used = system.memory_total.saturating_sub(system.memory_free);
        let version = alloc::format!("{} · {}", system.version, system.commit);
        let failed = match failed.is_empty() {
            true => Value::Text(t.fact_none().into()),
            false => Value::List(failed),
        };
        Ok(Data::Facts(Rc::new(Vec::from([
            self.fact(
                "version",
                t.fact_version(),
                Value::Text(version),
                Format::Plain,
            ),
            self.fact(
                "generation",
                t.fact_generation(),
                Value::Int(system.generation.into()),
                Format::Plain,
            ),
            self.fact(
                "uptime",
                t.fact_uptime(),
                Value::Int(system.uptime_ns as i64),
                Format::Duration,
            ),
            self.fact(
                "processors",
                t.fact_processors(),
                Value::Int(system.processors.into()),
                Format::Plain,
            ),
            self.fact(
                "load",
                t.fact_load(),
                Value::Text(locale.percent(busy as f64 / time)),
                Format::Plain,
            ),
            self.fact(
                "memory",
                t.fact_memory(),
                Value::Int(used as i64),
                Format::Memory,
            ),
            self.fact(
                "memory-total",
                t.fact_memory_total(),
                Value::Int(system.memory_total as i64),
                Format::Memory,
            ),
            self.fact(
                "running",
                t.fact_running(),
                Value::Int(running as i64),
                Format::Plain,
            ),
            self.fact("failed", t.fact_failed(), failed, Format::Plain),
        ]))))
    }

    async fn store(&self) -> Result<Data> {
        let t = self.t;
        let (stats, medium) = self.session.world.store().await?;
        let place = match medium.place {
            Place::Disk => medium.disk,
            _ => t.fact_memory_only().into(),
        };
        let number = |value: u64| Value::Int(i64::try_from(value).unwrap_or(i64::MAX));
        Ok(Data::Facts(Rc::new(Vec::from([
            self.fact("place", t.fact_place(), Value::Text(place), Format::Plain),
            self.fact(
                "objects",
                t.fact_objects(),
                number(stats.objects),
                Format::Plain,
            ),
            self.fact(
                "versions",
                t.fact_versions(),
                number(stats.versions),
                Format::Plain,
            ),
            self.fact("used", t.fact_used(), number(stats.used), Format::Size),
            self.fact(
                "capacity",
                t.fact_capacity(),
                number(stats.capacity),
                Format::Size,
            ),
            self.fact(
                "saved",
                t.fact_saved(),
                number(stats.deduplicated),
                Format::Size,
            ),
            self.fact(
                "generation",
                t.fact_state(),
                number(stats.generation),
                Format::Plain,
            ),
        ]))))
    }

    async fn mandate(
        &mut self,
        bound: &Bound,
        number: &dyn Fn(&str) -> Result<usize>,
    ) -> Result<Data> {
        let t = self.t;
        if !bound.0.is_empty() {
            let effect = match bound.text("effect") {
                Some("observe") => Effect::Observe,
                Some("reversible") => Effect::Reversible,
                _ => Effect::Irreversible,
            };
            let optional = |name: &str| -> Result<Option<u32>> {
                match bound.number(name) {
                    Some(_) => number(name).map(|n| Some(n.clamp(1, 100_000) as u32)),
                    None => Ok(None),
                }
            };
            let limits = Limits {
                effect,
                scope: bound.object("in"),
                minutes: optional("minutes")?,
                budget: optional("budget")?,
            };
            let is_all = limits.effect == Effect::Irreversible
                && limits.scope.is_none()
                && limits.minutes.is_none()
                && limits.budget.is_none();
            let limits = (!is_all).then_some(limits);
            self.session.world.limit(limits.clone()).await?;
            self.session.limits.replace(limits);
        }
        let limits = self.session.limits();
        let word = match limits
            .as_ref()
            .map_or(Effect::Irreversible, |limits| limits.effect)
        {
            Effect::Observe => t.mandate_observe(),
            Effect::Reversible => t.mandate_reversible(),
            Effect::Irreversible => t.mandate_all(),
        };
        let mut facts = Vec::from([self.fact(
            "effect",
            t.parameter_effect(),
            Value::Text(word.into()),
            Format::Plain,
        )]);
        if let Some(limits) = limits {
            if let Some(scope) = limits.scope {
                let name = self.session.world.object(scope).await?.name;
                facts.push(self.fact(
                    "in",
                    t.parameter_collection(),
                    Value::Text(name),
                    Format::Plain,
                ));
            }
            let numbers = [
                ("minutes", t.parameter_minutes(), limits.minutes),
                ("budget", t.parameter_budget(), limits.budget),
            ];
            for (name, label, value) in numbers {
                if let Some(value) = value {
                    facts.push(self.fact(name, label, Value::Int(value.into()), Format::Plain));
                }
            }
        }
        Ok(Data::Facts(Rc::new(facts)))
    }

    fn help(&mut self, name: Option<&str>, span: &Span) -> Result<Data> {
        let locale = self.around.locale;
        let Some(name) = name else {
            let rows = BUILTINS.iter().map(|(english, german, builtin)| {
                let name = match locale.language {
                    synordel_i18n::Language::German => alloc::format!("{german} · {english}"),
                    synordel_i18n::Language::English => (*english).into(),
                };
                Vec::from([
                    Value::Text(name),
                    Value::Text(builtin.describe(locale).description),
                    Value::Text(effect_name(Effect::Observe, locale).into()),
                ])
            });
            self.output.note = Some(self.t.note_help().into());
            let Data::Table(table) = self.table(Builtin::Help, rows.collect()) else {
                return Ok(Data::Nothing);
            };
            return Ok(Data::Table(table.select(&[0, 1])));
        };
        let name = name.to_lowercase();
        if let Some(builtin) = Builtin::parse(&name) {
            return Ok(Data::Help(Rc::new(builtin.describe(locale))));
        }
        let action = self.around.actions.iter().find(|action| action.id == name);
        match action {
            Some(action) => Ok(Data::Help(Rc::new(action.clone()))),
            None => Err(Failure::at(self.t.problem_unknown_command(&name), span)),
        }
    }
}

/// Parameter that takes what comes through the chain: the first required one
/// of its type that has no argument with its name.
pub fn piped_parameter<'a>(
    parameters: &'a [Parameter],
    command: &Command,
    input: &Data,
) -> Option<&'a str> {
    let kind = match input {
        Data::Nothing | Data::Help(_) | Data::Facts(_) => return None,
        Data::Table(table) if table.rows.is_empty() || table.objects().next().is_some() => {
            ValueType::Object
        }
        Data::Table(_) => return None,
        Data::Text(_) => ValueType::Text,
        Data::Value(Value::List(items)) => items
            .first()
            .map_or(ValueType::None, synordel_appkit::values::type_of),
        Data::Value(value) => synordel_appkit::values::type_of(value),
    };
    let named = |parameter: &Parameter| {
        let mut arguments = command.arguments.iter();
        arguments.any(|a| {
            a.name
                .as_ref()
                .is_some_and(|(name, _)| is_called(parameter, name))
        })
    };
    let found = parameters.iter().find(|parameter| {
        parameter.required
            && !named(parameter)
            && (parameter.r#type == kind || parameter.r#type == ValueType::None)
    });
    found.map(|parameter| parameter.name.as_str())
}

/// Instances of drivers and applications have a number behind their name.
fn is_from(source: &str, component: &str) -> bool {
    let rest = source.strip_prefix(component);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('#'))
}

/// Whether a parameter that is not the first one takes a value without its
/// name: if it is needed, or if the value is one of its few possible ones.
/// Everything else would make a further search word mean something else.
pub fn takes_unnamed(parameter: &Parameter, word: Option<&str>) -> bool {
    let fits = |word: &str| {
        let word = word.to_lowercase();
        parameter.choices.iter().any(|choice| {
            let own = matches!(&choice.value, Value::Text(text) if text.to_lowercase() == word);
            own || choice.label.to_lowercase() == word
        })
    };
    parameter.required || word.map_or(!parameter.choices.is_empty(), fits)
}

/// Several arguments for one parameter are one list.
fn join(a: Value, b: Value) -> Value {
    let list = |value| match value {
        Value::List(items) => items,
        value => Vec::from([value]),
    };
    let mut all = list(a);
    for value in list(b) {
        if !all.iter().any(|other| compare(other, &value).is_eq()) {
            all.push(value);
        }
    }
    Value::List(all)
}

/// Note, line and words of each, as `task.find` answers.
fn task_rows(value: &Value) -> Option<Vec<(ObjectId, i64, &str)>> {
    let Value::List(items) = value else {
        return None;
    };
    fn row(item: &Value) -> Option<(ObjectId, i64, &str)> {
        let Value::List(row) = item else {
            return None;
        };
        match &row[..] {
            [Value::Object(note), Value::Int(line), Value::Text(task)] => {
                Some((*note, *line, task.as_str()))
            }
            _ => None,
        }
    }
    let rows: Option<Vec<_>> = items.iter().map(row).collect();
    rows.filter(|rows| !rows.is_empty())
}
