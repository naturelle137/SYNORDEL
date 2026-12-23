//! The objects of a new store: an explanation, an overview of the keyboard,
//! and a small project with relations, a picture and a note with a history, so
//! that everything can be tried at once. Texts: `welcome/<language>/`.
//!
//! A history takes several transactions. Until everything is there its note has
//! the property `setup` with the step it has reached, and an interrupted start
//! is continued by the next one. The explanation comes last, so that it is the
//! newest object.

use alloc::vec::Vec;

use synordel_rt::warn;
use synordel_store::{
    CONTAINS, Cause, Error, ObjectId, ObjectInfo, Origin, Property, Query, Relation, Result, Value,
};

use crate::medium::Store;

const NOTE: &str = "text/note";
const COLLECTION: &str = "system/collection";
const PICTURE: &str = "image/png";
/// Property of the note whose history is not complete yet.
const SETUP: &str = "setup";
/// Generations a new store can have before its history is complete. Later on
/// nothing is searched.
const LAST_GENERATION: u64 = 32;

const SYMBOL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/symbol.png"));
const SKETCH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sketch.png"));

struct Note {
    name: &'static str,
    text: &'static str,
}

/// One state of the note with a history.
struct State {
    text: &'static str,
    /// Why it was changed.
    message: &'static str,
}

struct Texts {
    /// Message of the first version of everything.
    created: &'static str,
    first_steps: &'static str,
    welcome: Note,
    keyboard: Note,
    symbol: &'static str,
    project: &'static str,
    idea: Note,
    shopping: Note,
    sketch: &'static str,
    /// Its first state, and the later ones on the main branch.
    plan: Note,
    states: [State; 2],
    branch: &'static str,
    /// Continues the second state on `branch`.
    variant: State,
}

macro_rules! text {
    ($path:literal) => {
        include_str!(concat!("../welcome/", $path, ".txt")).trim_ascii()
    };
}

static GERMAN: Texts = Texts {
    created: "Beim Einrichten angelegt",
    first_steps: "Erste Schritte",
    welcome: Note {
        name: "Willkommen bei Synordel",
        text: text!("de/welcome"),
    },
    keyboard: Note {
        name: "Tastatur im Überblick",
        text: text!("de/keyboard"),
    },
    symbol: "Das Zeichen von Synordel",
    project: "Beispiel: Balkon bepflanzen",
    idea: Note {
        name: "Idee für den Balkon",
        text: text!("de/idea"),
    },
    shopping: Note {
        name: "Einkaufsliste Balkon",
        text: text!("de/shopping"),
    },
    sketch: "Skizze vom Balkon",
    plan: Note {
        name: "Pflanzplan",
        text: text!("de/plan-1"),
    },
    states: [
        State {
            text: text!("de/plan-2"),
            message: "Mengen, Plätze und Termin ergänzt",
        },
        State {
            text: text!("de/plan-3"),
            message: "Kapuzinerkresse statt Geranien, Kalender",
        },
    ],
    branch: "Mehr Schatten",
    variant: State {
        text: text!("de/plan-shade"),
        message: "Variante, falls der Baum stehen bleibt",
    },
};

static ENGLISH: Texts = Texts {
    created: "Created during setup",
    first_steps: "First steps",
    welcome: Note {
        name: "Welcome to Synordel",
        text: text!("en/welcome"),
    },
    keyboard: Note {
        name: "Keyboard overview",
        text: text!("en/keyboard"),
    },
    symbol: "The Synordel symbol",
    project: "Example: planting the balcony",
    idea: Note {
        name: "Idea for the balcony",
        text: text!("en/idea"),
    },
    shopping: Note {
        name: "Shopping list for the balcony",
        text: text!("en/shopping"),
    },
    sketch: "Sketch of the balcony",
    plan: Note {
        name: "Planting plan",
        text: text!("en/plan-1"),
    },
    states: [
        State {
            text: text!("en/plan-2"),
            message: "Added numbers, places and a date",
        },
        State {
            text: text!("en/plan-3"),
            message: "Nasturtium instead of geraniums, calendar",
        },
    ],
    branch: "More shade",
    variant: State {
        text: text!("en/plan-shade"),
        message: "Variant in case the tree stays",
    },
};

fn cause(message: &str) -> Cause {
    Cause::new(Origin::System, "Synordel", message)
}

/// Fills a new store and completes what an interrupted start has left.
/// Without space or with a failing disk the store stays as it is: the system
/// does not need these objects.
pub async fn prepare(store: &Store, english: bool) {
    let texts = if english { &ENGLISH } else { &GERMAN };
    let result = async {
        match store.stats().generation {
            1 => create(store, texts).await?,
            2..=LAST_GENERATION => {}
            _ => return Ok(()),
        }
        // At most one step is left open by an interruption, and each of these
        // goes one step further.
        while let Some((plan, step)) = unfinished(store).await? {
            advance(store, texts, plan, step).await?;
        }
        Ok::<(), Error>(())
    };
    if let Err(error) = result.await {
        warn!("the first objects are not complete: {error}");
    }
}

fn step(step: i64) -> Property {
    Property {
        name: SETUP.into(),
        value: match step {
            0 => Value::None,
            step => Value::Int(step),
        },
    }
}

/// The project with the first state of its plan.
async fn create(store: &Store, texts: &Texts) -> Result<()> {
    let mut changes = store.begin(cause(texts.created));
    let project = changes
        .create(COLLECTION, texts.project, "", Vec::new())
        .await?;
    let idea = changes
        .create(NOTE, texts.idea.name, texts.idea.text, Vec::new())
        .await?;
    let sketch = changes
        .create(PICTURE, texts.sketch, SKETCH, Vec::new())
        .await?;
    let shopping = changes
        .create(NOTE, texts.shopping.name, texts.shopping.text, Vec::new())
        .await?;
    let plan = changes
        .create(NOTE, texts.plan.name, texts.plan.text, [step(1)].to_vec())
        .await?;
    for (source, kind, target) in [
        (project, CONTAINS, idea),
        (project, CONTAINS, plan),
        (project, CONTAINS, shopping),
        (project, CONTAINS, sketch),
        (plan, "derived-from", idea),
        (shopping, "derived-from", plan),
        (sketch, "about", plan),
    ] {
        changes.relate(relation(source, kind, target))?;
    }
    changes.commit().await.map(drop)
}

fn relation(source: ObjectId, kind: &str, target: ObjectId) -> Relation {
    Relation {
        source,
        target,
        kind: kind.into(),
        origin: Origin::System,
        confidence: 100,
        // That of the transaction
        time: 0,
    }
}

/// The note whose history is not complete, and the step it has reached.
async fn unfinished(store: &Store) -> Result<Option<(ObjectInfo, i64)>> {
    let notes = Query {
        kinds: [NOTE.into()].to_vec(),
        ..Query::default()
    };
    for note in store.query(&notes).await? {
        let step = note.properties.iter().find(|p| p.name == SETUP);
        if let Some(Property {
            value: Value::Int(step),
            ..
        }) = step
        {
            let step = *step;
            return Ok(Some((note, step)));
        }
    }
    Ok(None)
}

async fn advance(store: &Store, texts: &Texts, plan: ObjectInfo, reached: i64) -> Result<()> {
    let commit = async |state: &State, next: i64| {
        let mut changes = store.begin(cause(state.message));
        changes
            .commit_object(plan.id, plan.head, state.text)
            .await?;
        changes.set_property(plan.id, step(next))?;
        changes.commit().await
    };
    match reached {
        1 => commit(&texts.states[0], 2).await,
        2 => commit(&texts.states[1], 3).await,
        3 => {
            let history = store.history(plan.id, 2).await?;
            let second = history.last().ok_or(Error::Corrupt)?.id;
            let mut changes = store.begin(cause(""));
            changes.branch(plan.id, texts.branch, second)?;
            changes.set_property(plan.id, step(4))?;
            changes.commit().await
        }
        4 => commit(&texts.variant, 5).await,
        _ => {
            let mut changes = store.begin(cause(texts.created));
            let symbol = changes
                .create(PICTURE, texts.symbol, SYMBOL, Vec::new())
                .await?;
            let keyboard = &texts.keyboard;
            let keyboard = changes
                .create(NOTE, keyboard.name, keyboard.text, Vec::new())
                .await?;
            let welcome = &texts.welcome;
            let welcome = changes
                .create(NOTE, welcome.name, welcome.text, Vec::new())
                .await?;
            let first_steps = changes
                .create(COLLECTION, texts.first_steps, "", Vec::new())
                .await?;
            for target in [welcome, keyboard, symbol] {
                changes.relate(relation(first_steps, CONTAINS, target))?;
            }
            let relations = store.relations(plan.id).await?;
            let mut around = relations.iter().filter(|r| r.kind == CONTAINS);
            if let Some(project) = around.find(|r| r.target == plan.id) {
                changes.relate(relation(welcome, "about", project.source))?;
            }
            // Fails if somebody has given the note such a property.
            if plan.branch != "main" {
                changes.switch_branch(plan.id, "main")?;
            }
            changes.set_property(plan.id, step(0))?;
            changes.commit().await
        }
    }
    .map(drop)
}
