//! Contexts as actions: everybody who may call actions can use them, and they
//! can be asked for in words. The bars of the desktop call them, too, so all
//! changes are in the same log and can be taken back the same way.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_action_kit::{Call, Describe, Done, Failure, Provider, object, text};
use synordel_appkit::contracts::actions::{ActionDescriptor, ActionError, Effect, Parameter};
use synordel_appkit::contracts::common::{ObjectId, Property, Value, ValueType};
use synordel_appkit::contracts::compositor::shell_control::Window;
use synordel_appkit::contracts::storage::StoreError;
use synordel_appkit::{Explain, Kit};
use synordel_i18n::Locale;
use synordel_idl::CallError;

use crate::contexts::KIND;
use crate::health::quoted;
use crate::shell::Shell;
use crate::state::Opening;
use crate::texts::Texts;

pub const CREATE: &str = "context.create";
pub const OPEN: &str = "context.open";
pub const CLOSE: &str = "context.close";
pub const SHOW: &str = "context.show";
pub const HIDE: &str = "context.hide";
pub const OVERVIEW: &str = "desktop.overview";
pub const WINDOW_CLOSE: &str = "window.close";
pub const WINDOW_MAXIMIZE: &str = "window.maximize";
pub const WINDOW_MINIMIZE: &str = "window.minimize";

/// Changes that can be taken back.
const STEPS: usize = 64;
/// Longest name of a context.
const NAME: usize = 80;

#[derive(Clone, Copy, Debug)]
enum Step {
    Created(ObjectId),
    Closed(ObjectId),
    /// Token of the store.
    Store(u64),
}

struct Contexts {
    shell: Rc<Shell>,
    steps: RefCell<BTreeMap<u64, Step>>,
}

/// Offers the actions as long as the shell lives.
pub(crate) fn offer(kit: &Kit, shell: &Rc<Shell>) {
    let provider = Contexts {
        shell: shell.clone(),
        steps: RefCell::default(),
    };
    let offer = synordel_action_kit::offer(kit.startup(), "actions", provider);
    shell.offer.replace(Some(offer));
}

impl Contexts {
    /// The context a call means: the current one without an argument.
    fn context(&self, call: &Call) -> Result<ObjectId, Failure> {
        let t = Texts::new(call.locale);
        let gone = || Failure::failed(t.context_unknown());
        let state = self.shell.state.borrow();
        let wanted = call.arguments.object("context").or(state.current);
        let known = wanted.filter(|id| state.context(*id).is_some());
        known.ok_or_else(gone)
    }

    fn name(&self, id: ObjectId, locale: Locale) -> String {
        let state = self.shell.state.borrow();
        let name = state.context(id).map_or("", |context| &context.name);
        quoted(name, locale.language)
    }

    /// The window in front, which a goal calls "the window".
    fn window(&self, call: &Call) -> Result<Window, Failure> {
        let state = self.shell.state.borrow();
        let context = state.current().map(|context| context.number());
        let mut windows = state.windows.iter();
        let front = windows.find(|w| Some(w.context) == context && !w.minimized);
        let none = || Failure::failed(Texts::new(call.locale).window_none());
        front.cloned().ok_or_else(none)
    }

    fn remember(&self, step: Step) -> u64 {
        let number = self.shell.number();
        let mut steps = self.steps.borrow_mut();
        steps.insert(number, step);
        if steps.len() > STEPS {
            steps.pop_first();
        }
        number
    }

    async fn create(&self, call: &Call) -> Result<Done, Failure> {
        let t = Texts::new(call.locale);
        let given = call.arguments.text("name").unwrap_or("").trim();
        let name: String = match given {
            "" => self.shell.free_name(),
            name => name
                .chars()
                .filter(|c| !c.is_control())
                .take(NAME)
                .collect(),
        };
        let id = self.shell.create_context(&name).await;
        let id = id.map_err(|error| failure(error, call.locale))?;
        self.shell.switch(id);
        let done = Done::new(t.context_created(quoted(&name, call.locale.language)));
        Ok(done
            .value(Value::Object(id))
            .undo(self.remember(Step::Created(id))))
    }

    async fn close(&self, call: &Call) -> Result<Done, Failure> {
        let t = Texts::new(call.locale);
        let id = self.context(call)?;
        if self.shell.state.borrow().contexts.len() < 2 {
            return Err(Failure::failed(t.context_last()));
        }
        let summary = t.context_closed(self.name(id, call.locale));
        let result = self.shell.put_away(id, true).await;
        result.map_err(|error| failure(error, call.locale))?;
        Ok(Done::new(summary).undo(self.remember(Step::Closed(id))))
    }

    async fn move_objects(&self, call: &Call, show: bool) -> Result<Done, Failure> {
        let t = Texts::new(call.locale);
        let context = self.context(call)?;
        let objects = call.arguments.objects("object");
        let name = self.name(context, call.locale);
        let token = match show {
            true => self.shell.add_objects(context, &objects, None).await,
            false => self.shell.remove_objects(context, &objects).await,
        };
        let token = token.map_err(|error| failure(error, call.locale))?;
        let count = objects.len() as i64;
        Ok(match (token, show) {
            (None, true) => Done::new(t.context_show_same(name)),
            (None, false) => Done::new(t.context_hide_same(name)),
            (Some(token), show) => {
                let summary = match show {
                    true => t.context_show_done(count, name),
                    false => t.context_hide_done(count, name),
                };
                Done::new(summary).undo(self.remember(Step::Store(token)))
            }
        })
    }
}

fn failure(error: CallError<StoreError>, locale: Locale) -> Failure {
    Failure::failed(error.explain(locale))
}

impl Provider for Contexts {
    fn describe(&self, locale: Locale) -> Vec<ActionDescriptor> {
        let t = Texts::new(locale);
        let objects = || Parameter {
            many: true,
            ..object("object", t.parameter_object(), &[])
        };
        let context = |required| Parameter {
            required,
            ..object("context", t.parameter_context(), &[KIND])
        };
        let optional = |parameter: Parameter| Parameter {
            required: false,
            ..parameter
        };
        Vec::from([
            Describe::new(CREATE, t.action_create_label(), Effect::Reversible)
                .description(t.action_create_description())
                .sentence(t.action_create_sentence())
                .icon("context")
                .returns(ValueType::Object)
                .parameter(optional(text("name", t.parameter_name())))
                .phrases(&[
                    "de: (erstelle|erstell|erzeuge|mach|mache|lege|leg|öffne|beginne) [einen] [neuen] Kontext [an] [namens|mit dem Namen|für] {name}",
                    "de: (erstelle|erstell|erzeuge|mach|mache|lege|leg|öffne|beginne) [einen] [neuen] Kontext [an]",
                    "de: neuer Kontext [namens|für] {name}",
                    "de: neuer Kontext",
                    "en: (create|make|add|start|open) [a] [new] context [named|called|for] {name}",
                    "en: (create|make|add|start) [a] [new] context",
                    "en: new context [named|called|for] {name}",
                    "en: new context",
                ])
                .build(),
            Describe::new(OPEN, t.action_open_label(), Effect::Observe)
                .description(t.action_open_description())
                .sentence(t.action_open_sentence())
                .icon("context")
                .parameter(context(true))
                .phrases(&[
                    "de: (wechsle|wechsel|geh|gehe|spring|springe) (zu|zum|in den) Kontext {context}",
                    "de: (wechsle|wechsel|geh|gehe|spring|springe) (zu|zum|zur) {context}",
                    "de: (öffne|zeige|zeig) [den] Kontext {context}",
                    "de: Kontext {context} [öffnen|zeigen]",
                    "en: (switch|go|jump) to [the] context {context}",
                    "en: (switch|go|jump) to {context}",
                    "en: (open|show) [the] context {context}",
                    "en: context {context}",
                ])
                .build(),
            Describe::new(CLOSE, t.action_close_label(), Effect::Reversible)
                .description(t.action_close_description())
                .sentence(t.action_close_sentence())
                .icon("close")
                .parameter(context(false))
                .phrases(&[
                    "de: (schließe|schließ|beende) [den] Kontext {context}",
                    "de: (schließe|schließ|beende) (diesen|den) [aktuellen] Kontext",
                    "de: Kontext {context} schließen",
                    "en: close [the] context {context}",
                    "en: close (this|the) [current] context",
                ])
                .build(),
            Describe::new(SHOW, t.action_show_label(), Effect::Reversible)
                .description(t.action_show_description())
                .sentence(t.action_show_sentence())
                .icon("pin")
                .on(&["*"])
                .parameter(objects())
                .parameter(context(false))
                .phrases(&[
                    "de: (zeige|zeig|lege|leg|hefte) {object} (im|in den|in) Kontext {context} [an]",
                    "de: (lege|leg|hefte) {object} auf (die Fläche|den Desktop|den Schreibtisch) [an]",
                    "en: (put|show|pin) {object} (in|to|on) [the] context {context}",
                    "en: (put|pin) {object} (on|to) the desktop",
                ])
                .build(),
            Describe::new(HIDE, t.action_hide_label(), Effect::Reversible)
                .description(t.action_hide_description())
                .sentence(t.action_hide_sentence())
                .icon("minus")
                .on(&["*"])
                .parameter(objects())
                .parameter(context(false))
                .phrases(&[
                    "de: (nimm|entferne) {object} (von der Fläche|vom Desktop|vom Schreibtisch)",
                    "de: (nimm|entferne) {object} aus [dem] Kontext {context}",
                    "en: (take|remove) {object} (off|from) the desktop",
                    "en: remove {object} from [the] context {context}",
                ])
                .build(),
            Describe::new(OVERVIEW, t.action_overview_label(), Effect::Observe)
                .description(t.action_overview_description())
                .sentence(t.action_overview_sentence())
                .icon("view")
                .phrases(&[
                    "de: (zeige|zeig|öffne) [mir] (alle Fenster|alle Sichten|die Übersicht)",
                    "de: Übersicht",
                    "en: show [me] (all windows|all views|the overview)",
                    "en: overview",
                ])
                .build(),
            Describe::new(WINDOW_CLOSE, t.window_close_label(), Effect::Observe)
                .description(t.window_close_description())
                .sentence(t.window_close_sentence())
                .icon("close")
                .phrases(&[
                    "de: (schließe|schließ|mach|mache) (das|dieses) Fenster [zu]",
                    "de: Fenster (schließen|zumachen|zu)",
                    "en: close [the|this] window",
                ])
                .build(),
            Describe::new(WINDOW_MAXIMIZE, t.window_maximize_label(), Effect::Observe)
                .description(t.window_maximize_description())
                .sentence(t.window_maximize_sentence())
                .icon("maximize")
                .phrases(&[
                    "de: (mach|mache|zeig|zeige) (das|dieses) Fenster (groß|so groß wie möglich|ganz groß|im Vollbild)",
                    "de: (maximiere|maximier) [das|dieses] Fenster",
                    "de: Fenster maximieren",
                    "de: Vollbild",
                    "en: (maximize|maximise) [the|this] window",
                    "en: make (the|this) window (big|full screen)",
                    "en: full screen",
                ])
                .build(),
            Describe::new(WINDOW_MINIMIZE, t.window_minimize_label(), Effect::Observe)
                .description(t.window_minimize_description())
                .sentence(t.window_minimize_sentence())
                .icon("minimize")
                .phrases(&[
                    "de: (minimiere|minimier|verstecke|versteck) [das|dieses] Fenster",
                    "de: Fenster (minimieren|verstecken)",
                    "en: (minimize|minimise|hide) [the|this] window",
                ])
                .build(),
        ])
    }

    async fn invoke(&self, call: Call) -> Result<Done, Failure> {
        match call.action.as_str() {
            CREATE => self.create(&call).await,
            OPEN => {
                let id = self.context(&call)?;
                self.shell.switch(id);
                Ok(Done::new(""))
            }
            CLOSE => self.close(&call).await,
            SHOW => self.move_objects(&call, true).await,
            HIDE => self.move_objects(&call, false).await,
            OVERVIEW => {
                self.shell.open(Opening::Overview);
                Ok(Done::new(""))
            }
            WINDOW_CLOSE => {
                self.shell.close_window(self.window(&call)?.id);
                Ok(Done::new(""))
            }
            WINDOW_MAXIMIZE => {
                self.shell.maximize_window(self.window(&call)?.id);
                Ok(Done::new(""))
            }
            WINDOW_MINIMIZE => {
                self.shell.minimize_window(self.window(&call)?.id);
                Ok(Done::new(""))
            }
            _ => Err(Failure::new(ActionError::UnknownAction, "")),
        }
    }

    async fn undo(&self, token: u64, locale: Locale) -> Result<String, Failure> {
        let t = Texts::new(locale);
        let step = self.steps.borrow_mut().remove(&token);
        let step = step.ok_or_else(|| Failure::new(ActionError::Expired, t.undo_gone()))?;
        let result = match step {
            Step::Created(id) => {
                if self.shell.state.borrow().contexts.len() < 2 {
                    return Err(Failure::failed(t.context_last()));
                }
                self.shell.put_away(id, true).await
            }
            Step::Closed(id) => {
                let back = self.shell.put_away(id, false).await;
                if back.is_ok() {
                    self.shell.switch(id);
                }
                back
            }
            Step::Store(token) => self.shell.undo_in_store(token).await,
        };
        match result {
            Ok(()) => Ok(t.undo_done().to_string()),
            Err(CallError::Service(StoreError::Conflict)) => Err(Failure::failed(t.undo_changed())),
            Err(error) => Err(failure(error, locale)),
        }
    }
}

/// Argument for the parameter `context`.
pub fn context_argument(id: ObjectId) -> Property {
    Property {
        name: "context".into(),
        value: Value::Object(id),
    }
}

/// Argument for the parameter `object`.
pub fn object_argument(objects: &[ObjectId]) -> Property {
    let value = match objects {
        [one] => Value::Object(*one),
        all => Value::List(all.iter().map(|id| Value::Object(*id)).collect()),
    };
    Property {
        name: "object".into(),
        value,
    }
}
