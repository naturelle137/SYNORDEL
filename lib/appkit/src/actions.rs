//! Actions as the desktop, the console and applications offer them.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_contracts::actions::{
    ActionDescriptor, ActionError, Actions, Effect, Outcome, Parameter,
};
use synordel_contracts::common::{Property, Value, ValueType};
use synordel_contracts::storage::ObjectInfo;
use synordel_i18n::Locale;
use synordel_idl::CallError;
use synordel_ui::{
    Badge, Cx, Element, ElementExt, Menu, Task, TextRole, Toast, Tone, badge, col, dialog, select,
    text, text_field, toggle,
};

use crate::link::Link;
use crate::problems::Explain;
use crate::texts::Texts;
use crate::values;

/// All actions the holder of a connection may call.
pub type ActionList = Rc<Vec<ActionDescriptor>>;

pub fn effect_name(effect: Effect, locale: Locale) -> &'static str {
    let t = Texts::new(locale);
    match effect {
        Effect::Observe => t.effect_observe(),
        Effect::Reversible => t.effect_reversible(),
        Effect::Irreversible => t.effect_irreversible(),
    }
}

/// What an action does to the world, in a word and a shape.
pub fn effect_badge(effect: Effect, locale: Locale) -> Badge {
    let (name, tone) = match effect {
        Effect::Observe => ("view", Tone::TextSecondary),
        Effect::Reversible => ("undo", Tone::Success),
        Effect::Irreversible => ("warning", Tone::Warning),
    };
    badge(effect_name(effect, locale)).icon(name).tone(tone)
}

/// Task that keeps the list of actions: sends it now, whenever it changes, and
/// after a restart of the service.
pub fn follow_actions<M: 'static>(
    link: &Link<Actions>,
    locale: Locale,
    message: impl Fn(ActionList) -> M + 'static,
) -> Task<M> {
    let message = Rc::new(message);
    link.follow(move |actions, sender| {
        let message = message.clone();
        async move {
            let _ = actions.set_locale(locale.language.code());
            let mut events = actions.events();
            loop {
                let Ok(list) = actions.list().await else {
                    return;
                };
                sender.send(message(Rc::new(list)));
                if events.next().await.is_none() {
                    return;
                }
            }
        }
    })
}

/// Why an action failed, in one sentence. The service knows more than the
/// kind of the error.
async fn reason(
    actions: &<Actions as synordel_idl::Contract>::Client,
    error: CallError<ActionError>,
    locale: Locale,
) -> String {
    let explained = match error {
        CallError::Service(_) => actions.reason().await.ok(),
        _ => None,
    };
    explained
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(|| error.explain(locale))
}

/// Runs an action. The error is a sentence for the user.
pub async fn invoke(
    link: &Link<Actions>,
    action: &str,
    arguments: &[Property],
    locale: Locale,
) -> Result<Outcome, String> {
    let gone = || CallError::<ActionError>::Disconnected.explain(locale);
    let actions = link.client().await.ok_or_else(gone)?;
    let _ = actions.set_locale(locale.language.code());
    match actions.invoke(action, arguments).await {
        Ok(outcome) => Ok(outcome),
        Err(error) => Err(reason(&actions, error, locale).await),
    }
}

/// Says what an action would do, without doing it.
pub async fn preview(
    link: &Link<Actions>,
    action: &str,
    arguments: &[Property],
    locale: Locale,
) -> Result<String, String> {
    let gone = || CallError::<ActionError>::Disconnected.explain(locale);
    let actions = link.client().await.ok_or_else(gone)?;
    let _ = actions.set_locale(locale.language.code());
    match actions.preview(action, arguments).await {
        Ok(text) => Ok(text),
        Err(error) => Err(reason(&actions, error, locale).await),
    }
}

/// Undoes what [`Outcome::undo`] stands for. Both results are sentences.
pub async fn undo(link: &Link<Actions>, token: u64, locale: Locale) -> Result<String, String> {
    let gone = || CallError::<ActionError>::Disconnected.explain(locale);
    let actions = link.client().await.ok_or_else(gone)?;
    let _ = actions.set_locale(locale.language.code());
    match actions.undo(token).await {
        Ok(text) if text.is_empty() => Ok(Texts::new(locale).action_undone().into()),
        Ok(text) => Ok(text),
        Err(error) => Err(reason(&actions, error, locale).await),
    }
}

/// Report about an action with "Undo" if that is possible: `message` gets the
/// token for [`undo`]. An action without anything to say has no report.
pub fn outcome_toast<M: Clone + 'static>(
    result: &Result<Outcome, String>,
    locale: Locale,
    message: impl FnOnce(u64) -> M,
) -> Task<M> {
    match result {
        Err(problem) => Task::toast(Toast::problem(problem.as_str())),
        Ok(outcome) if outcome.summary.is_empty() && outcome.undo == 0 => Task::none(),
        Ok(outcome) => {
            let toast = Toast::new(outcome.summary.as_str());
            Task::toast(match outcome.undo {
                0 => toast,
                token => toast.action(Texts::new(locale).action_undo(), message(token)),
            })
        }
    }
}

/// Parameter that takes the object an action is offered on.
fn object_parameter<'a>(action: &'a ActionDescriptor, kind: &str) -> Option<&'a Parameter> {
    action.parameters.iter().find(|parameter| {
        parameter.r#type == ValueType::Object && values::kind_accepted(&parameter.kinds, kind)
    })
}

/// Actions the desktop offers on objects of `kind`.
pub fn actions_for<'a>(
    actions: &'a [ActionDescriptor],
    kind: &str,
) -> impl Iterator<Item = &'a ActionDescriptor> {
    let kind = kind.to_string();
    actions.iter().filter(move |action| {
        let offered = action.applies_to.iter();
        offered.clone().any(|p| values::kind_matches(p, &kind))
            && object_parameter(action, &kind).is_some()
    })
}

/// Menu with all actions for an object; `message` gets the chosen one. The
/// permanent ones are at the end.
pub fn object_menu<M: Clone + 'static>(
    actions: &[ActionDescriptor],
    kind: &str,
    locale: Locale,
    message: impl Fn(&ActionDescriptor) -> M,
) -> Menu<M> {
    let mut menu = Menu::new();
    let mut last = None;
    for effect in Effect::ALL {
        for action in actions_for(actions, kind).filter(|a| a.effect == *effect) {
            if last.replace(*effect).is_some_and(|last| last != *effect) {
                menu = menu.separator();
            }
            let asks = ActionPrompt::new(action, None).has_questions_besides(kind);
            let more = if asks { " …" } else { "" };
            menu = menu
                .item(action.label.clone() + more, message(action))
                .icon(&action.icon);
            if *effect == Effect::Irreversible {
                menu = menu.danger();
            }
        }
    }
    if last.is_none() {
        menu = menu.heading(Texts::new(locale).action_none_for_object());
    }
    menu
}

#[derive(Clone, Debug)]
enum Answer {
    Text(String),
    Flag(bool),
    /// Index in the choices of the parameter or in the objects offered.
    Chosen(Option<usize>),
    /// Given by the place the action was started from.
    Fixed(Value),
}

struct Question {
    parameter: Parameter,
    answer: Answer,
    objects: Vec<ObjectInfo>,
}

/// Change of a field in an [`ActionPrompt`].
#[derive(Clone, Debug)]
pub enum PromptInput {
    Text(usize, String),
    Flag(usize, bool),
    Choose(usize, usize),
}

/// Dialog that asks for the parameters an action still needs.
pub struct ActionPrompt {
    pub action: ActionDescriptor,
    questions: Vec<Question>,
}

impl ActionPrompt {
    /// `object` answers the parameter it fits.
    pub fn new(action: &ActionDescriptor, object: Option<&ObjectInfo>) -> ActionPrompt {
        let fixed = object
            .and_then(|object| object_parameter(action, &object.kind))
            .map(|parameter| parameter.name.clone());
        let question = |parameter: &Parameter| Question {
            parameter: parameter.clone(),
            answer: match (object, parameter.r#type) {
                (Some(object), _) if fixed.as_ref() == Some(&parameter.name) => {
                    Answer::Fixed(Value::Object(object.id))
                }
                (_, ValueType::Bool) => Answer::Flag(false),
                (_, ValueType::Object) => Answer::Chosen(None),
                _ if !parameter.choices.is_empty() => Answer::Chosen(None),
                _ => Answer::Text(String::new()),
            },
            objects: Vec::new(),
        };
        ActionPrompt {
            questions: action.parameters.iter().map(question).collect(),
            action: action.clone(),
        }
    }

    /// Whether something is asked, or the action can run at once.
    pub fn has_questions(&self) -> bool {
        let mut open = self.questions.iter();
        open.any(|q| !matches!(q.answer, Answer::Fixed(_)))
    }

    fn has_questions_besides(&self, kind: &str) -> bool {
        let object = object_parameter(&self.action, kind);
        let mut open = self.action.parameters.iter();
        open.any(|parameter| object.is_none_or(|object| object.name != parameter.name))
    }

    /// Questions that need a list of objects, with the kinds that fit.
    pub fn wanted_objects(&self) -> impl Iterator<Item = (usize, &[String])> {
        let questions = self.questions.iter().enumerate();
        questions.filter_map(|(index, question)| {
            let open = matches!(question.answer, Answer::Chosen(_));
            (open && question.parameter.r#type == ValueType::Object)
                .then_some((index, question.parameter.kinds.as_slice()))
        })
    }

    /// Answer to [`ActionPrompt::wanted_objects`].
    pub fn set_objects(&mut self, index: usize, objects: Vec<ObjectInfo>) {
        if let Some(question) = self.questions.get_mut(index) {
            question.objects = objects;
        }
    }

    pub fn input(&mut self, input: PromptInput) {
        let (index, answer) = match input {
            PromptInput::Text(index, text) => (index, Answer::Text(text)),
            PromptInput::Flag(index, on) => (index, Answer::Flag(on)),
            PromptInput::Choose(index, chosen) => (index, Answer::Chosen(Some(chosen))),
        };
        if let Some(question) = self.questions.get_mut(index) {
            question.answer = answer;
        }
    }

    /// The arguments, `None` while something is missing or wrong.
    pub fn arguments(&self, cx: &Cx) -> Option<Vec<Property>> {
        let mut arguments = Vec::new();
        for question in &self.questions {
            match question.value(cx) {
                Ok(Some(value)) => arguments.push(Property {
                    name: question.parameter.name.clone(),
                    value,
                }),
                Ok(None) if !question.parameter.required => {}
                _ => return None,
            }
        }
        Some(arguments)
    }

    /// Dialog for a [`synordel_ui::stack!`] above the view.
    pub fn view<M: Clone + 'static>(
        &self,
        cx: &Cx,
        input: impl Fn(PromptInput) -> M + Clone + 'static,
        run: M,
        cancel: M,
    ) -> Element<M> {
        let t = Texts::new(cx.locale);
        let mut view = dialog(self.action.label.as_str())
            .icon(self.action.icon.as_str(), Tone::AccentText)
            .cancel(t.action_cancel(), cancel);
        if !self.action.description.is_empty() {
            view = view.text(self.action.description.as_str());
        }
        let is_text = |question: &Question| matches!(question.answer, Answer::Text(_));
        let first = self.questions.iter().position(is_text);
        for (index, question) in self.questions.iter().enumerate() {
            let field = question.view(index, cx, input.clone(), first == Some(index));
            if let Some(field) = field {
                view = view.content(field);
            }
        }
        view = view
            .content(effect_badge(self.action.effect, cx.locale).align(synordel_ui::Align::Start));
        let label = self.action.label.as_str();
        let view = match self.action.effect {
            Effect::Irreversible => view.confirm_danger(label, run),
            _ => view.confirm(label, run),
        };
        view.confirm_enabled(self.arguments(cx).is_some()).into()
    }
}

impl Question {
    /// `Err`: the text does not fit the type.
    fn value(&self, cx: &Cx) -> Result<Option<Value>, ()> {
        Ok(match &self.answer {
            Answer::Fixed(value) => Some(value.clone()),
            Answer::Flag(on) => Some(Value::Bool(*on)),
            Answer::Chosen(None) => None,
            Answer::Chosen(Some(index)) => {
                if self.parameter.r#type == ValueType::Object {
                    self.objects
                        .get(*index)
                        .map(|object| Value::Object(object.id))
                } else {
                    let choice = self.parameter.choices.get(*index);
                    choice.map(|choice| choice.value.clone())
                }
            }
            Answer::Text(text) if text.trim().is_empty() => None,
            Answer::Text(text) => {
                // A parameter of any type gets the text as it is.
                let wanted = match self.parameter.r#type {
                    ValueType::None => ValueType::Text,
                    wanted => wanted,
                };
                let value = values::parse(text, wanted, cx.now, cx.locale);
                Some(value.ok_or(())?)
            }
        })
    }

    fn view<M: Clone + 'static>(
        &self,
        index: usize,
        cx: &Cx,
        input: impl Fn(PromptInput) -> M + Clone + 'static,
        first: bool,
    ) -> Option<Element<M>> {
        let t = Texts::new(cx.locale);
        let is_flag = matches!(self.answer, Answer::Flag(_));
        let label = if self.parameter.required || is_flag {
            self.parameter.label.clone()
        } else {
            t.action_optional(&self.parameter.label)
        };
        let field: Element<M> = match &self.answer {
            Answer::Fixed(_) => return None,
            Answer::Flag(on) => {
                return Some(
                    toggle(label, *on)
                        .on_change(move |on| input(PromptInput::Flag(index, on)))
                        .into(),
                );
            }
            Answer::Chosen(chosen) => {
                let options: Vec<String> = if self.parameter.r#type == ValueType::Object {
                    self.objects
                        .iter()
                        .map(|object| object.name.clone())
                        .collect()
                } else {
                    let choices = self.parameter.choices.iter();
                    choices.map(|choice| choice.label.clone()).collect()
                };
                if options.is_empty() {
                    text(t.action_no_objects()).secondary().into()
                } else {
                    select(options, *chosen)
                        .placeholder(t.action_choose())
                        .on_select(move |chosen| input(PromptInput::Choose(index, chosen)))
                        .into()
                }
            }
            Answer::Text(value) => {
                let field = text_field(value.as_str())
                    .label(label.as_str())
                    .problem(self.value(cx).is_err())
                    .on_input(move |text| input(PromptInput::Text(index, text)));
                if first {
                    field.autofocus()
                } else {
                    field.into()
                }
            }
        };
        let hint = match (self.value(cx), self.parameter.r#type) {
            (Err(()), ValueType::Int | ValueType::Float) => Some(
                text(t.action_number_wanted())
                    .role(TextRole::Small)
                    .tone(Tone::Danger),
            ),
            _ => None,
        };
        Some(
            col![
                text(label)
                    .role(TextRole::SmallLabel)
                    .tone(Tone::TextSecondary),
                field
            ]
            .push_some(hint)
            .gap(4)
            .into(),
        )
    }
}
