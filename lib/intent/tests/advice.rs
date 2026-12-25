//! Help while typing, ambiguity, hostile input and speed.

mod common;

use std::collections::BTreeMap;

use common::{DAY, Fixture, NOW, id, info, locale};
use synordel_contracts::actions::{ActionDescriptor, Parameter};
use synordel_contracts::common::{ObjectId, Value, ValueType};
use synordel_contracts::intent::intent::{Step, Suggestion};
use synordel_contracts::storage::ObjectInfo;
use synordel_interpreter::{
    COLLECTION, Catalogue, Goal, Index, Missing, Misunderstanding, Proposal, World, advise,
    result_of, step_of, suggest,
};

fn suggestions(fixture: &Fixture, text: &str, language: &str) -> Vec<Suggestion> {
    let searches = BTreeMap::new();
    let world = World {
        index: &fixture.index,
        catalogue: &fixture.catalogue,
        searches: &searches,
    };
    suggest(&fixture.goal(text, None, language), &world)
}

fn titles(fixture: &Fixture, text: &str, language: &str) -> Vec<String> {
    let all = suggestions(fixture, text, language);
    all.into_iter().map(|s| s.title).collect()
}

#[test]
fn an_empty_line_offers_a_start() {
    let fixture = Fixture::new("de-DE");
    let all = suggestions(&fixture, "", "de-DE");
    assert_eq!(all[0].title, "Ideen");
    assert_eq!(all[0].completion, "Öffne „Ideen“");
    let create = all.iter().find(|s| s.title == "Notiz erstellen").unwrap();
    assert_eq!(create.completion, "Erstelle Notiz");
    let rename = all.iter().find(|s| s.title == "Umbenennen").unwrap();
    assert_eq!(rename.completion, "Benenne ");
    assert_eq!(rename.detail, "Benenne ‹Objekt› in ‹Name› um");
}

#[test]
fn beginnings_are_continued() {
    let fixture = Fixture::new("de-DE");
    for (text, title) in [
        ("Eink", "Einkauf"),
        ("umb", "Umbenennen"),
        ("bene", "Umbenennen"),
        ("lös", "Löschen"),
        ("kons", "Konsole"),
        ("dunk", "Design ändern: Dunkel"),
        ("traglf", "Tragflächen"),
        ("stelle die spr", "Sprache ändern"),
    ] {
        let all = titles(&fixture, text, "de-DE");
        assert!(all.iter().any(|t| t == title), "{text}: {all:?}");
    }
    let all = suggestions(&fixture, "benenne eink", "de-DE");
    assert_eq!(all[0].completion, "benenne „Einkauf“ in ", "{all:?}");
    let all = suggestions(&fixture, "Lege Ideen in Ar", "de-DE");
    assert!(!all.is_empty());
    let english = Fixture::new("en-US");
    let all = suggestions(&english, "rename shop", "en-US");
    assert_eq!(all[0].completion, "rename “Shopping List” to ", "{all:?}");
}

#[test]
fn complete_goals_come_first() {
    let fixture = Fixture::new("de-DE");
    let all = suggestions(&fixture, "Benenne Einkauf in Liste um", "de-DE");
    assert_eq!(all[0].title, "„Einkauf“ in „Liste“ umbenennen");
    assert_eq!(all[0].completion, "Benenne Einkauf in Liste um");
    let all = suggestions(&fixture, "17 * 3", "de-DE");
    assert_eq!((all[0].title.as_str(), all.len()), ("51", 1));
}

/// What a suggestion of an object or an application offers, works.
#[test]
fn completions_are_understood() {
    let fixture = Fixture::new("de-DE");
    let mut checked = 0;
    for text in [
        "",
        "e",
        "ein",
        "ar",
        "kon",
        "öffne ",
        "öffne ein",
        "lösche tr",
        "notiz",
        "dunkel",
        "zeig",
        "rez",
        "sys",
        "alle",
    ] {
        for suggestion in suggestions(&fixture, text, "de-DE") {
            if suggestion.completion.ends_with(' ') {
                continue;
            }
            let goal = fixture.goal(&suggestion.completion, None, "de-DE");
            let result = fixture.read(&goal);
            assert!(result.is_ok(), "{text}: {suggestion:?}: {result:?}");
            checked += 1;
        }
    }
    assert!(checked > 30, "{checked}");
}

#[test]
fn ambiguous_names_give_several_plans() {
    let mut fixture = Fixture::new("de-DE");
    fixture
        .index
        .insert(&info(100, "Bericht", "text/note", NOW - DAY, NOW - DAY));
    fixture.index.insert(&info(
        101,
        "Bericht",
        "text/note",
        NOW - 2 * DAY,
        NOW - 2 * DAY,
    ));
    let plans = fixture
        .read(&fixture.goal("Lösche Bericht", None, "de-DE"))
        .unwrap();
    assert_eq!(plans.len(), 2);
    // The one that was used last is tried first.
    assert_eq!(plans[0].steps[0].arguments[0].value, Value::Object(id(100)));
    // The one in view is no longer ambiguous.
    let goal = fixture.goal("Lösche diese Notiz", Some(id(101)), "de-DE");
    let plans = fixture.read(&goal).unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].steps[0].arguments[0].value, Value::Object(id(101)));
}

/// The objects of the first argument, for each plan.
fn meant(plans: &[Proposal]) -> Vec<Vec<ObjectId>> {
    let mut all: Vec<Vec<ObjectId>> = Vec::new();
    for plan in plans {
        let mut objects = match &plan.steps[0].arguments[0].value {
            Value::Object(id) => vec![*id],
            Value::List(items) => items
                .iter()
                .map(|item| match item {
                    Value::Object(id) => *id,
                    other => panic!("{other:?}"),
                })
                .collect(),
            other => panic!("{other:?}"),
        };
        objects.sort();
        all.push(objects);
    }
    all
}

fn note(number: usize, name: &str) -> ObjectInfo {
    let time = NOW - (number as i64 - 99) * DAY;
    info(number, name, "text/note", time, time)
}

/// `Neue Notiz` is what a note without a name is called.
#[test]
fn a_new_note_is_never_the_one_in_view() {
    let mut fixture = Fixture::new("de-DE");
    let einkauf = fixture.ids["Einkauf"];
    let read =
        |fixture: &Fixture, text: &str, focus| fixture.read(&fixture.goal(text, focus, "de-DE"));
    let nobody = Err(Misunderstanding::Object(Missing::NoFocus));
    for text in [
        "Lösche Neue Notiz",
        "Lösche die neue Notiz",
        "Delete the new note",
    ] {
        assert_eq!(read(&fixture, text, Some(einkauf)), nobody, "{text}");
        assert_eq!(read(&fixture, text, None), nobody, "{text}");
    }
    fixture.index.insert(&note(100, "Neue Notiz"));
    fixture.index.insert(&note(101, "New note"));
    for (text, action, number) in [
        ("Lösche Neue Notiz", "object.discard", 100),
        ("Lösche die neue Notiz", "object.discard", 100),
        ("Lösche Neue Notiz endgültig", "object.erase", 100),
        ("Benenne Neue Notiz in X um", "object.rename", 100),
        ("Delete New note", "object.discard", 101),
        ("Rename the new note to X", "object.rename", 101),
        // `sie` would be the first, a new one is not.
        ("Öffne Einkauf und lösche Neue Notiz", "object.open", 0),
    ] {
        for focus in [Some(einkauf), None] {
            let plans = read(&fixture, text, focus).unwrap();
            assert_eq!(plans.len(), 1, "{text}");
            assert_eq!(plans[0].steps[0].action, action, "{text}");
            let step = plans[0].steps.last().unwrap();
            let expected = if number == 0 { 100 } else { number };
            assert_eq!(
                step.arguments[0].value,
                Value::Object(id(expected)),
                "{text}"
            );
        }
    }
    // What the plan makes comes before a name.
    let goal = "Erstelle eine Notiz und lege die neue Notiz in Arbeit";
    let plans = read(&fixture, goal, Some(einkauf)).unwrap();
    let object = &plans[0].steps[1].arguments[0].value;
    assert!(matches!(object, Value::Object(id) if step_of(*id) == Some(1)));
    // Both can be meant, so the user decides.
    fixture.index.insert(&note(102, "Diese Notiz"));
    let plans = read(&fixture, "Lösche diese Notiz", Some(einkauf)).unwrap();
    assert_eq!(meant(&plans), [[id(102)], [einkauf]]);
}

#[test]
fn a_list_with_an_ambiguous_name_gives_several_plans() {
    let mut fixture = Fixture::new("de-DE");
    fixture.index.insert(&note(100, "Bericht"));
    fixture.index.insert(&note(101, "Bericht"));
    let strand = fixture.ids["Strand"];
    for (text, action) in [
        ("Lösche Bericht und Strand", "object.discard"),
        ("Lösche Bericht und Strand endgültig", "object.erase"),
        (
            "Verschiebe Strand und Bericht nach Archiv",
            "collection.move",
        ),
    ] {
        let plans = fixture.read(&fixture.goal(text, None, "de-DE")).unwrap();
        assert!(plans.iter().all(|plan| plan.steps[0].action == action));
        let mut expected = [[strand, id(100)], [strand, id(101)]];
        expected.iter_mut().for_each(|both| both.sort());
        assert_eq!(meant(&plans), expected, "{text}");
        // The user can tell which is which.
        assert_ne!(plans[0].understanding, plans[1].understanding, "{text}");
    }
    // One of them in Recovery is one of them as well, where it can be meant.
    let mut away = note(101, "Bericht");
    away.recovery = true;
    fixture.index.insert(&away);
    let goal = fixture.goal("Lösche Bericht und Strand endgültig", None, "de-DE");
    let plans = fixture.read(&goal).unwrap();
    assert_eq!(plans.len(), 2);
    assert!(
        plans[1]
            .understanding
            .contains("„Bericht“ (in der Wiederherstellung, geändert ")
    );
    let goal = fixture.goal("Lösche Bericht und Strand", None, "de-DE");
    let plans = fixture.read(&goal).unwrap();
    assert_eq!(plans.len(), 1);
    // More than can be shown: not one of them by chance.
    for number in 102..107 {
        fixture.index.insert(&note(number, "Bericht"));
    }
    let goal = fixture.goal("Lege Bericht und Strand in Archiv", None, "de-DE");
    let why = fixture.read(&goal).unwrap_err();
    assert_eq!(
        why,
        Misunderstanding::Object(Missing::Several("Bericht".into()))
    );
    let goal = fixture.goal("Lösche Bericht und Strand", None, "de-DE");
    assert!(fixture.read(&goal).unwrap().len() > 1);
}

/// The plan names one or two objects of many, so a set may not be a guess.
#[test]
fn a_set_to_be_changed_is_taken_literally() {
    let mut fixture = Fixture::new("de-DE");
    fixture
        .index
        .insert(&info(100, "Arbeitsgruppe", COLLECTION, NOW, NOW));
    for (number, name) in [
        (101, "Rom"),
        (102, "Stromrechnung"),
        (103, "Romreise"),
        (104, "Test"),
        (105, "Testament"),
        (106, "Test 2"),
    ] {
        fixture.index.insert(&note(number, name));
    }
    fixture
        .index
        .set_members(id(100), [id(102), id(105)].into_iter().collect());
    let read = |fixture: &Fixture, text: &str| fixture.read(&fixture.goal(text, None, "de-DE"));
    // The collection that is meant is not there.
    fixture.index.remove(fixture.ids["Arbeit"]);
    let missing = Err(Misunderstanding::Object(Missing::Collection(
        "Arbeit".into(),
    )));
    for text in [
        "Lösche alle Notizen aus Arbeit",
        "Lösche alle Notizen aus Arbeit endgültig",
        "Verschiebe alle Notizen aus Arbeit nach Archiv",
        "Entferne alle Notizen aus Arbeit",
        "Delete all notes in Arbeit",
    ] {
        assert_eq!(read(&fixture, text), missing, "{text}");
    }
    // Looking for something may be a guess.
    let plans = read(&fixture, "Finde alle Notizen aus Arbeit").unwrap();
    assert_eq!(plans[0].steps[0].action, "object.find");
    // Said in another form it is the same collection.
    let plans = read(&fixture, "Lösche alle Notizen aus der Arbeits Gruppe").unwrap();
    assert_eq!(meant(&plans), [[id(102), id(105)]]);

    // Two collections of the same name are two meanings.
    fixture.index.insert(&info(
        107,
        "Arbeitsgruppe",
        COLLECTION,
        NOW - DAY,
        NOW - DAY,
    ));
    fixture
        .index
        .set_members(id(107), [id(101)].into_iter().collect());
    let plans = read(&fixture, "Lösche alle Notizen aus Arbeitsgruppe").unwrap();
    assert_eq!(meant(&plans), [vec![id(102), id(105)], vec![id(101)]]);

    // A word is not a part of another one. `Rom` is also in the content of the
    // `Urlaubsplan`, and that is a guess.
    for text in [
        "Lösche alle Notizen über Rom",
        "Delete everything about Rom",
    ] {
        let plans = read(&fixture, text).unwrap();
        let mut expected = vec![id(101), id(103), fixture.ids["Urlaubsplan"]];
        expected.sort();
        assert_eq!(meant(&plans), [expected], "{text}");
        assert!(plans[0].confidence < 90, "{}", plans[0].confidence);
    }
    let plans = read(&fixture, "Lösche alle Notizen namens Test").unwrap();
    assert_eq!(meant(&plans), [[id(104), id(106)]]);
    assert!(plans[0].confidence >= 90);
}

/// However many are in the collection, it is never about all notes there are.
#[test]
fn a_collection_with_one_note_or_none_is_not_everything() {
    let mut fixture = Fixture::new("de-DE");
    for (number, name) in [(100, "Einzeln"), (101, "Leer")] {
        fixture
            .index
            .insert(&info(number, name, COLLECTION, NOW, NOW));
    }
    fixture.index.insert(&note(102, "Bericht"));
    fixture
        .index
        .set_members(id(100), [id(102)].into_iter().collect());
    let read = |text: &str| fixture.read(&fixture.goal(text, None, "de-DE"));
    for text in [
        "Verschiebe alle Notizen aus Einzeln nach Archiv",
        "Verschiebe alle Notizen von Einzeln nach Archiv",
        "Verschiebe die letzte Notiz aus Einzeln nach Archiv",
        "Entferne alle Notizen aus Einzeln",
        "Remove all notes from Einzeln",
    ] {
        assert_eq!(meant(&read(text).unwrap()), [[id(102)]], "{text}");
    }
    for text in [
        "Verschiebe alle Notizen aus Leer nach Archiv",
        "Verschiebe alle Notizen von Leer nach Archiv",
        "Entferne alle Notizen aus Leer",
    ] {
        let nothing = Misunderstanding::Object(Missing::Nothing);
        assert_eq!(read(text), Err(nothing), "{text}");
    }
    let plans = read("Verschiebe alle Notizen von gestern nach Archiv").unwrap();
    assert_eq!(meant(&plans), [[fixture.ids["Urlaubsplan"]]]);
}

/// What is said about a named object has to be true, too.
#[test]
fn a_name_with_a_description_is_not_any_object_of_that_name() {
    let mut fixture = Fixture::new("de-DE");
    for (number, days) in [(100, 0), (101, 1)] {
        let time = NOW - days * DAY;
        let twin = info(number, "Doppelt", COLLECTION, time, time);
        fixture.index.insert(&twin);
        fixture.index.insert(&note(number + 10, "Bericht"));
        let members = [id(number + 10)].into_iter().collect();
        fixture.index.set_members(id(number), members);
    }
    let read = |text: &str| fixture.read(&fixture.goal(text, None, "de-DE"));
    // Two collections of the same name have one each.
    for text in [
        "Lösche Bericht aus Doppelt",
        "Lösche Bericht aus Doppelt endgültig",
    ] {
        let plans = read(text).unwrap();
        assert_eq!(meant(&plans), [[id(110)], [id(111)]], "{text}");
    }
    let einkauf = fixture.ids["Einkauf"];
    let plans = read("Lösche die Notiz Einkauf mit Milch").unwrap();
    assert_eq!(meant(&plans), [[einkauf]]);
    for text in [
        "Lösche Einkauf mit Rabatt",
        "Lösche Einkauf zu Weihnachten endgültig",
    ] {
        let why = read(text).unwrap_err();
        assert!(
            matches!(why, Misunderstanding::Object(Missing::Name { .. })),
            "{text}: {why:?}"
        );
    }
    // Marks alone say nothing, not everything.
    let nothing = Misunderstanding::Object(Missing::Nothing);
    assert_eq!(read("Lösche alle Notizen über \"!!!\""), Err(nothing));
}

/// What cannot be brought back is named, not counted.
#[test]
fn a_plan_names_everything_it_erases() {
    let mut fixture = Fixture::new("de-DE");
    for number in 0..5 {
        fixture
            .index
            .insert(&note(100 + number, &format!("Rom {number}")));
    }
    let read = |text: &str| {
        let plans = fixture.read(&fixture.goal(text, None, "de-DE")).unwrap();
        plans[0].understanding.clone()
    };
    let names = "„Rom 0“, „Rom 1“, „Rom 2“, „Rom 3“ und „Rom 4“";
    let erase = read("Lösche alle Notizen namens Rom endgültig");
    assert_eq!(erase, format!("{names} endgültig löschen"));
    // Up to eight are named, whatever the plan does with them.
    let discard = read("Lösche alle Notizen namens Rom");
    assert!(discard.starts_with(names), "{discard}");
}

#[test]
fn reasons_are_told() {
    let fixture = Fixture::new("de-DE");
    let searches = BTreeMap::new();
    let world = World {
        index: &fixture.index,
        catalogue: &fixture.catalogue,
        searches: &searches,
    };
    let advice = |text: &str, language: &str| {
        let goal = fixture.goal(text, None, language);
        let why = fixture.read(&goal).unwrap_err();
        advise(&goal, &world, &why)
    };
    let (reason, more) = advice("Öffne Quarkspeise", "de-DE");
    assert_eq!(reason, "Ich finde kein Objekt mit dem Namen „Quarkspeise“.");
    assert!(
        more.iter().any(|s| s.title.starts_with("Nach ")),
        "{more:?}"
    );
    let (reason, more) = advice("Wie wird das Wetter morgen?", "de-DE");
    assert!(
        reason.contains("nicht verstanden") || reason.contains("finde kein"),
        "{reason}"
    );
    assert!(!more.is_empty());
    for (question, language) in [
        ("Was kannst du?", "de-DE"),
        ("hilfe", "de-DE"),
        ("What can you do?", "en-US"),
    ] {
        let (reason, more) = advice(question, language);
        assert!(reason.starts_with("Sa"), "{question}: {reason}");
        assert!(more.len() >= 6, "{question}: {more:?}");
        assert!(
            more.iter()
                .all(|s| s.icon != "discovery" || !s.title.contains(question))
        );
        let typing = suggestions(&fixture, question, language);
        assert_eq!(typing, more, "{question}");
    }
    let (reason, _) = advice("Verschiebe Einkauf in den Garten nicht", "de-DE");
    assert!(!reason.is_empty());
    assert_eq!(
        advice("Lösche alle Videos", "de-DE").0,
        "Darauf passt kein Objekt."
    );
    assert!(advice("Lösche das", "de-DE").0.contains("welches Objekt"));
    assert_eq!(
        advice("Open pudding", "en-US").0,
        "I cannot find an object named “pudding”."
    );
}

/// Actions of applications work through their phrases, or their label.
#[test]
fn new_actions_are_understood() {
    let mut fixture = Fixture::new("de-DE");
    let object = Parameter {
        name: "object".into(),
        label: "Objekt".into(),
        r#type: ValueType::Object,
        required: true,
        ..Parameter::default()
    };
    let mut actions = core::mem::take(&mut fixture.catalogue).actions;
    actions.push(ActionDescriptor {
        id: "note.export".into(),
        label: "Exportieren".into(),
        parameters: vec![object.clone()],
        phrases: vec![
            "de: exportiere {object} als (Text|Markdown)".into(),
            "de: exportiere {nothing}".into(),
            "de: (kaputt {object}".into(),
        ],
        ..ActionDescriptor::default()
    });
    actions.push(ActionDescriptor {
        id: "note.print".into(),
        label: "Drucken".into(),
        parameters: vec![object],
        ..ActionDescriptor::default()
    });
    fixture.catalogue = Catalogue::new(actions);
    assert_eq!(
        fixture.catalogue.problems.len(),
        2,
        "{:?}",
        fixture.catalogue.problems
    );
    for (text, action) in [
        (
            "Exportiere bitte die Notiz Einkauf als Markdown",
            "note.export",
        ),
        ("Einkauf drucken", "note.print"),
        ("Kannst du Einkauf drucken?", "note.print"),
    ] {
        let plans = fixture.read(&fixture.goal(text, None, "de-DE")).unwrap();
        assert_eq!(plans[0].steps[0].action, action, "{text}");
        assert_eq!(
            plans[0].steps[0].arguments[0].value,
            Value::Object(fixture.ids["Einkauf"])
        );
    }
}

/// What a model might propose is checked like everything else.
#[test]
fn proposals_are_checked() {
    let fixture = Fixture::new("de-DE");
    let plan = fixture
        .read(&fixture.goal("Erstelle eine Notiz A und öffne sie", None, "de-DE"))
        .unwrap()
        .remove(0);
    let good = |plan: &Proposal| plan.check(&fixture.catalogue, locale("de-DE")).is_ok();
    assert!(good(&plan));
    let change = |change: fn(&mut Vec<Step>)| {
        let mut plan = plan.clone();
        change(&mut plan.steps);
        good(&plan)
    };
    assert!(!change(|steps| steps.clear()));
    assert!(!change(|steps| steps[0].action = "system.explode".into()));
    assert!(!change(
        |steps| steps[0].arguments[0].name = "nonsense".into()
    ));
    assert!(!change(
        |steps| steps[1].arguments[0].value = Value::Object(result_of(2))
    ));
    assert!(!change(|steps| steps[1].arguments[0].value = Value::Int(1)));
    // It cannot make an action look more harmless than it is.
    assert!(!change(|steps| {
        steps[0].effect = synordel_contracts::actions::Effect::Observe
    }));
}

#[test]
fn long_texts_can_be_dictated() {
    let fixture = Fixture::new("de-DE");
    let long = "Zeile und Wort, ".repeat(2000);
    let text = format!("Notiz: {long}");
    let plans = fixture.read(&fixture.goal(&text, None, "de-DE")).unwrap();
    let Value::Text(content) = &plans[0].steps[0].arguments[0].value else {
        panic!("{:?}", plans[0].steps[0]);
    };
    assert_eq!(content, long.trim());
    let result = fixture.read(&fixture.goal(&long, None, "de-DE"));
    assert_eq!(result, Err(Misunderstanding::TooLong));
}

/// Time this thread has had a processor. Other programs on the computer do not
/// make it longer.
fn processor_time() -> std::time::Duration {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    let first = text.split_whitespace().next().unwrap();
    std::time::Duration::from_nanos(first.parse().unwrap())
}

/// Words of the corpus in random order: no panic, valid plans, no endless
/// work.
#[test]
fn nonsense_is_harmless() {
    let fixture = Fixture::new("de-DE");
    let words: Vec<&str> = include_str!("corpus/german.txt")
        .split(|c: char| c.is_whitespace() || c == '(' || c == '=')
        .chain([
            "„", "“", "\"", "'", ":", ",", "%", "€", "\u{301}", "𝔘", "und", "und", "und", "alle",
            "von", "in",
        ])
        .filter(|word| !word.is_empty())
        .collect();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    let mut slowest = 0;
    for _ in 0..3000 {
        let count = 1 + next(14);
        let text = (0..count)
            .map(|_| words[next(words.len())])
            .collect::<Vec<_>>()
            .join(" ");
        let goal = fixture.goal(&text, None, "de-DE");
        let start = processor_time();
        if let Ok(plans) = fixture.read(&goal) {
            assert!(plans.len() <= 4);
            for plan in plans {
                plan.check(&fixture.catalogue, locale("de-DE"))
                    .unwrap_or_else(|failure| panic!("{text}: {failure}: {plan:?}"));
            }
        }
        suggestions(&fixture, &text, "de-DE");
        slowest = slowest.max((processor_time() - start).as_millis());
    }
    println!("slowest: {slowest} ms");
    assert!(slowest < 2000);
}

/// 10,000 objects. The limit of 5 ms holds for release builds; the test only
/// checks it there.
#[test]
fn fast_enough_for_every_key_press() {
    let mut fixture = Fixture::new("de-DE");
    let first = [
        "Bericht",
        "Protokoll",
        "Rechnung",
        "Skizze",
        "Reise",
        "Messung",
        "Entwurf",
        "Brief",
        "Plan",
        "Liste",
    ];
    let second = [
        "Garten",
        "Werkstatt",
        "Turbine",
        "Schule",
        "Küche",
        "Sommer",
        "Rumpf",
        "Antrieb",
        "Familie",
        "Archiv",
    ];
    let mut index = core::mem::take(&mut fixture.index);
    for number in 0..10_000 {
        let name = format!(
            "{} {} {}",
            first[number % 10],
            second[number / 10 % 10],
            number / 100
        );
        let time = NOW - number as i64 * 60_000_000_000;
        index.insert(&info(1000 + number, &name, "text/note", time, time));
    }
    fixture.index = index;
    let whole = "Benenne Rechnung Turbine 42 in Rechnung Antrieb um";
    let mut worst = (0, String::new());
    let mut all = Vec::new();
    // Processor time, so that a busy host does not count. It advances in steps
    // of some milliseconds, hence the mean of several rounds.
    let rounds = if cfg!(debug_assertions) { 1 } else { 16 };
    let cost = |fixture: &Fixture, text: &str| {
        let start = processor_time();
        for _ in 0..rounds {
            suggestions(fixture, text, "de-DE");
        }
        (processor_time() - start).as_micros() / rounds
    };
    for end in whole.char_indices().map(|(at, _)| at).chain([whole.len()]) {
        let time = cost(&fixture, &whole[..end]);
        all.push(time);
        if time > worst.0 {
            worst = (time, whole[..end].to_string());
        }
    }
    for text in [
        "Rechnugn Turbnie 42",
        "Lösche alle Notizen von heute",
        "Öffne Xylofon",
        "protokoll",
        "lege rechnung schule 3 und brief küche 7 in arbeit",
        "Lösche alle Notizen älter als eine Woche",
        "Lösche die drei größten Objekte",
        "Lösche alle Notizen ohne Schlagwort außer Rechnung Turbine 42",
    ] {
        let time = cost(&fixture, text);
        println!("{time} us: {text}");
        all.push(time);
        if time > worst.0 {
            worst = (time, text.to_string());
        }
    }
    all.sort();
    println!(
        "median {} us, worst {} us: {}",
        all[all.len() / 2],
        worst.0,
        worst.1
    );
    if !cfg!(debug_assertions) {
        assert!(worst.0 < 5000, "{worst:?}");
    }
    let _: (Goal<'_>, Index) = (fixture.goal("", None, "de-DE"), Index::default());
}
