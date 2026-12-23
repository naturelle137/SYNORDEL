//! Menus and dialogs for actions.

use std::rc::Rc;

use synordel_appkit::contracts::actions::{
    ActionDescriptor, Effect, Outcome, Parameter, ParameterChoice,
};
use synordel_appkit::contracts::common::{ObjectId, Property, Value, ValueType};
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::testing::save;
use synordel_appkit::ui::testing::{Setup, Stage};
use synordel_appkit::ui::*;
use synordel_appkit::{ActionPrompt, PromptInput, about, object_menu, object_row, outcome_toast};
use synordel_i18n::Language;

fn object(n: u8, kind: &str, name: &str) -> ObjectInfo {
    ObjectInfo {
        id: ObjectId { bytes: [n; 16] },
        kind: kind.into(),
        name: name.into(),
        modified: 1_798_012_000_000_000_000,
        ..Default::default()
    }
}

fn parameter(name: &str, label: &str, r#type: ValueType, required: bool) -> Parameter {
    Parameter {
        name: name.into(),
        label: label.into(),
        r#type,
        required,
        ..Default::default()
    }
}

fn actions() -> Vec<ActionDescriptor> {
    let object = || parameter("object", "Objekt", ValueType::Object, true);
    let action = |id: &str, label: &str, icon: &str, effect, parameters| ActionDescriptor {
        id: id.into(),
        label: label.into(),
        icon: icon.into(),
        effect,
        parameters,
        applies_to: vec!["*".into()],
        ..Default::default()
    };
    vec![
        action(
            "object.erase",
            "Endgültig löschen",
            "close",
            Effect::Irreversible,
            vec![object()],
        ),
        ActionDescriptor {
            description: "Gibt dem Objekt einen anderen Namen.".into(),
            ..action(
                "object.rename",
                "Umbenennen",
                "edit",
                Effect::Reversible,
                vec![
                    object(),
                    parameter("name", "Neuer Name", ValueType::Text, true),
                ],
            )
        },
        action(
            "object.export",
            "Übertragen",
            "arrow-right",
            Effect::Reversible,
            vec![
                object(),
                Parameter {
                    kinds: vec!["system/collection".into()],
                    ..parameter("target", "Sammlung", ValueType::Object, true)
                },
                parameter("copies", "Anzahl", ValueType::Int, true),
                Parameter {
                    choices: vec![
                        ParameterChoice {
                            value: Value::Int(1),
                            label: "Klein".into(),
                            words: vec![],
                        },
                        ParameterChoice {
                            value: Value::Int(2),
                            label: "Groß".into(),
                            words: vec![],
                        },
                    ],
                    ..parameter("size", "Größe", ValueType::Int, false)
                },
                parameter("links", "Beziehungen mitnehmen", ValueType::Bool, false),
            ],
        ),
        action(
            "object.open",
            "Öffnen",
            "view",
            Effect::Observe,
            vec![object()],
        ),
        ActionDescriptor {
            applies_to: vec!["image/*".into()],
            ..action(
                "image.turn",
                "Drehen",
                "redo",
                Effect::Reversible,
                vec![object()],
            )
        },
    ]
}

struct Sample {
    actions: Rc<Vec<ActionDescriptor>>,
    note: Rc<ObjectInfo>,
    prompt: Option<ActionPrompt>,
    ran: Vec<(String, Vec<Property>)>,
    undone: u64,
    about: bool,
}

#[derive(Clone)]
enum Message {
    Chosen(String),
    Prompt(PromptInput),
    Run,
    Cancel,
    Undo(u64),
    About(bool),
}

impl App for Sample {
    type Message = Message;

    fn view(&self, cx: &Cx) -> Element<Message> {
        let (actions, note, locale) = (self.actions.clone(), self.note.clone(), cx.locale);
        let menu = move || {
            object_menu(&actions, &note.kind, locale, |action| {
                Message::Chosen(action.id.clone())
            })
        };
        let content = col![
            object_row(&self.note, cx),
            menu_button("Aktionen", menu),
            button("Über").on_press(Message::About(true)),
        ]
        .gap(8)
        .padding(16);
        let prompt = self.prompt.as_ref();
        let prompt = prompt.map(|p| p.view(cx, Message::Prompt, Message::Run, Message::Cancel));
        let about = about("Notizen", "note", None, cx.locale, Message::About(false));
        stack![content]
            .push_some(prompt)
            .push_some(self.about.then_some(about))
            .into()
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        match message {
            Message::Chosen(id) => {
                let action = self.actions.iter().find(|a| a.id == id).unwrap();
                let mut prompt = ActionPrompt::new(action, Some(&self.note));
                let wanted: Vec<_> = prompt
                    .wanted_objects()
                    .map(|(index, kinds)| (index, kinds.to_vec()))
                    .collect();
                for (index, kinds) in wanted {
                    assert_eq!(kinds, ["system/collection"]);
                    prompt.set_objects(index, vec![object(9, "system/collection", "Reise")]);
                }
                let asks = prompt.has_questions();
                self.prompt = Some(prompt);
                if !asks {
                    return Task::message(Message::Run);
                }
            }
            Message::Prompt(input) => {
                if let Some(prompt) = &mut self.prompt {
                    prompt.input(input);
                }
            }
            Message::Run => {
                let Some(prompt) = self.prompt.take() else {
                    return Task::none();
                };
                let arguments = prompt.arguments(cx).unwrap();
                self.ran.push((prompt.action.id.clone(), arguments));
                let result = Ok(Outcome {
                    value: Value::None,
                    summary: "Erledigt".into(),
                    undo: 7,
                });
                return outcome_toast(&result, cx.locale, Message::Undo);
            }
            Message::Cancel => self.prompt = None,
            Message::Undo(token) => self.undone = token,
            Message::About(open) => self.about = open,
        }
        Task::none()
    }
}

fn stage(setup: Setup) -> Stage<Sample> {
    let app = Sample {
        actions: Rc::new(actions()),
        note: Rc::new(object(1, "text/note", "Ideen für Lissabon")),
        prompt: None,
        ran: vec![],
        undone: 0,
        about: false,
    };
    Stage::new(app, setup)
}

/// Opens the menu and chooses an entry with the keyboard.
fn choose(stage: &mut Stage<Sample>, entry: usize) {
    stage.click("Aktionen");
    stage.rest();
    for _ in 0..entry {
        stage.keys("Down");
    }
    stage.keys("Enter");
    stage.rest();
}

#[test]
fn an_action_without_questions_runs_and_is_undone() {
    let mut stage = stage(Setup::default());
    stage.click("Aktionen");
    stage.rest();
    let outline = stage.outline();
    assert!(!outline.contains("Drehen"), "only for pictures: {outline}");
    let order = "Öffnen | Umbenennen … | Übertragen … | Endgültig löschen";
    assert!(outline.contains(order), "{outline}");
    save(stage.image(), "appkit", "menu");
    stage.keys("Escape");
    choose(&mut stage, 1);
    let note = Property {
        name: "object".into(),
        value: Value::Object(ObjectId { bytes: [1; 16] }),
    };
    assert_eq!(stage.app().ran, [("object.open".to_string(), vec![note])]);
    stage.rest();
    stage.click("Rückgängig");
    assert_eq!(stage.app().undone, 7);
}

#[test]
fn a_dialog_asks_for_what_is_missing() {
    let mut stage = stage(Setup::default());
    choose(&mut stage, 2);
    // Nothing happens without a name.
    stage.keys("Enter");
    assert!(stage.app().prompt.is_some());
    stage.type_text("Lissabon");
    save(stage.image(), "appkit", "rename");
    stage.keys("Enter");
    let (id, arguments) = &stage.app().ran[0];
    assert_eq!(id, "object.rename");
    assert_eq!(arguments[1].value, Value::Text("Lissabon".into()));
}

#[test]
fn a_parameter_of_any_type_takes_text() {
    let mut action = actions().remove(1);
    action.parameters = vec![parameter("value", "Wert", ValueType::None, true)];
    let mut prompt = ActionPrompt::new(&action, None);
    prompt.input(PromptInput::Text(0, "blau".into()));
    let cx = Cx {
        locale: synordel_appkit::locale("de-DE"),
        now: 0,
        width: 800,
        height: 600,
        dark: true,
        focused: true,
    };
    let arguments = prompt.arguments(&cx).unwrap();
    assert_eq!(arguments[0].value, Value::Text("blau".into()));
}

#[test]
fn a_dialog_with_all_kinds_of_questions() {
    let small = Setup {
        dark: false,
        height: 560,
        scale: 150,
        ..Setup::default()
    };
    let mut stage = stage(small);
    choose(&mut stage, 3);
    stage.type_text("drei");
    save(stage.image(), "appkit", "questions");
    assert!(stage.outline().contains("Hier gehört eine Zahl hin"));
    stage.keys("Ctrl+A");
    stage.type_text("3");
    // Collection and size through their lists.
    stage.keys("Shift+Tab");
    stage.keys("Enter");
    stage.rest();
    stage.keys("Down");
    stage.keys("Enter");
    stage.rest();
    stage.click("Beziehungen mitnehmen");
    // Past "cancel" to the button of the action.
    stage.keys("Tab");
    stage.keys("Tab");
    stage.keys("Enter");
    let values: Vec<_> = stage.app().ran[0].1.iter().map(|p| &p.value).collect();
    assert_eq!(values[1], &Value::Object(ObjectId { bytes: [9; 16] }));
    assert_eq!(values[2], &Value::Int(3));
    assert_eq!(values[3], &Value::Bool(true));
}

#[test]
fn about_names_version_and_licence() {
    let mut stage = stage(Setup {
        language: Language::English,
        ..Setup::default()
    });
    stage.click("Über");
    stage.rest();
    let outline = stage.outline();
    assert!(outline.contains("EUPL-1.2") && outline.contains(synordel_appkit::VERSION));
    save(stage.image(), "appkit", "about");
    stage.keys("Escape");
    assert!(!stage.app().about);
}
