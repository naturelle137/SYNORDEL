//! Every condition of #23 joined with every other by `und`, for every action
//! that takes several objects: the plan is the union of what each half selects
//! alone.
//!
//! One kind of pair is not: after `außer …` a further `und` may go on with the
//! exceptions. A name does (`außer Einkauf und Ideen`); anything else is refused
//! as it could be either.

#[allow(dead_code, reason = "the corpus uses more of it")]
mod common;

use std::collections::BTreeSet;

use common::{Fixture, Row};
use synordel_contracts::common::{ObjectId, Value};
use synordel_interpreter::{COLLECTION, Missing, Misunderstanding, Proposal, step_of};

const MORE: &[Row] = &[
    ("Urlaub", COLLECTION, 90.0, 60.0, "", "", ""),
    ("Meer", "image/jpeg", 3.0, 3.0, "Urlaub", "", ""),
    ("Berg", "image/jpeg", 4.0, 4.0, "Urlaub", "", ""),
    ("Packliste", "text/note", 10.0, 10.0, "", "", "Koffer"),
];

const GERMAN: &[&str] = &[
    "die Notizen älter als zwei Wochen",
    "die Notizen neuer als zwei Tage",
    "die Notizen ohne Schlagwort",
    "alle Notizen außer Einkauf",
    "alles außer den Bildern",
    "die drei größten Objekte",
    "die zwei kleinsten Notizen",
    "die Bilder in Urlaub, die nicht in Archiv sind",
    "die Bilder",
    "die Notizen in Arbeit",
    "Einkauf",
];

const ENGLISH: &[&str] = &[
    "the notes older than two weeks",
    "the notes newer than two days",
    "the notes without a tag",
    "all notes except Einkauf",
    "everything except the pictures",
    "the three largest objects",
    "the two smallest notes",
    "the pictures in Urlaub that are not in Archiv",
    "the pictures",
    "the notes in Arbeit",
    "Einkauf",
];

/// What is said before and after the objects, and the action meant.
const GERMAN_VERBS: &[(&str, &str, &str)] = &[
    ("Lösche ", "", "object.discard"),
    ("Verschiebe ", " nach Archiv", "collection.move"),
    ("Füge ", " zu Archiv hinzu", "collection.add"),
    ("Markiere ", " mit alt", "object.tag"),
    ("Entferne ", " aus Reisen", "collection.remove"),
];

const ENGLISH_VERBS: &[(&str, &str, &str)] = &[
    ("Delete ", "", "object.discard"),
    ("Move ", " to Archiv", "collection.move"),
    ("Add ", " to Archiv", "collection.add"),
    ("Tag ", " as alt", "object.tag"),
    ("Remove ", " from Reisen", "collection.remove"),
];

/// Halves with a list of exceptions.
const EXCEPT: &[usize] = &[3, 4];
/// The half that is a name.
const NAME: &str = "Einkauf";

type Selected = Result<(String, BTreeSet<ObjectId>), Misunderstanding>;

/// Action and objects of the only step of the only plan.
fn selected(fixture: &Fixture, language: &str, text: &str) -> Selected {
    let goal = fixture.goal(text, None, language);
    let plans: Vec<Proposal> = fixture.read(&goal)?;
    let [plan] = &plans[..] else {
        panic!("{text}: {} plans", plans.len());
    };
    let [step] = &plan.steps[..] else {
        panic!("{text}: {plan:#?}");
    };
    let first = step.arguments.iter().find(|a| a.name == "object");
    let mut all = BTreeSet::new();
    let mut put = |value: &Value| match value {
        Value::Object(id) => assert!(step_of(*id).is_none() && all.insert(*id), "{text}"),
        other => panic!("{text}: {other:?}"),
    };
    match &first.unwrap_or_else(|| panic!("{text}: no object")).value {
        Value::List(items) => items.iter().for_each(&mut put),
        one => put(one),
    }
    Ok((step.action.clone(), all))
}

fn pairs(language: &str, halves: &[&str], verbs: &[(&str, &str, &str)], and: &str) {
    let fixture = Fixture::with(language, MORE);
    let name = |all: &BTreeSet<ObjectId>| -> Vec<String> {
        let named = |id: &ObjectId| fixture.index.get(*id).unwrap().name.clone();
        all.iter().map(named).collect()
    };
    let mut failures = Vec::new();
    for (verb, rest, action) in verbs {
        // What a half takes alone: nothing where it says that nothing fits.
        let alone: Vec<BTreeSet<ObjectId>> = halves
            .iter()
            .map(|half| {
                let text = format!("{verb}{half}{rest}");
                match selected(&fixture, language, &text) {
                    Ok((got, all)) => {
                        assert_eq!(got, *action, "{text}");
                        all
                    }
                    Err(Misunderstanding::Object(Missing::Nothing)) => BTreeSet::new(),
                    Err(why) => panic!("{text}: {why:?}"),
                }
            })
            .collect();
        for (a, first) in halves.iter().enumerate() {
            for (b, second) in halves.iter().enumerate() {
                if a == b {
                    continue;
                }
                let text = format!("{verb}{first} {and} {second}{rest}");
                let mut union: BTreeSet<ObjectId> = alone[a].union(&alone[b]).copied().collect();
                // Before a bare name `also` stays: two steps or a refusal
                // will do, another action will not.
                if *second == NAME && and.contains(' ') {
                    let plans = fixture.read(&fixture.goal(&text, None, language));
                    let steps = plans.iter().flatten().flat_map(|plan| &plan.steps);
                    for step in steps.filter(|step| step.action != *action) {
                        failures.push(format!("{text}: {}", step.action));
                    }
                    continue;
                }
                if EXCEPT.contains(&a) {
                    if *second != NAME {
                        match selected(&fixture, language, &text) {
                            Err(Misunderstanding::Object(Missing::Condition(part)))
                                if second.contains(&part) || part.contains(second) => {}
                            other => failures.push(format!("{text}: not refused: {other:?}")),
                        }
                        continue;
                    }
                    // One more exception.
                    union = alone[a].clone();
                    union.remove(&fixture.ids[NAME]);
                }
                match selected(&fixture, language, &text) {
                    Ok((got, all)) if got == *action && all == union => {}
                    Err(Misunderstanding::Object(Missing::Nothing)) if union.is_empty() => {}
                    Ok((got, all)) => failures.push(format!(
                        "{text}: WRONG {got} {:?}, union {:?}",
                        name(&all),
                        name(&union)
                    )),
                    Err(why) => failures.push(format!("{text}: {why:?}")),
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{}: {}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn german() {
    for and in ["und", "und auch"] {
        pairs("de-DE", GERMAN, GERMAN_VERBS, and);
    }
}

#[test]
fn english() {
    for and in ["and", "and also"] {
        pairs("en-US", ENGLISH, ENGLISH_VERBS, and);
    }
}
