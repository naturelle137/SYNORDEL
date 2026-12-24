//! Help while typing, ambiguity, hostile input and speed.

mod common;

use std::collections::BTreeMap;
use std::time::Instant;

use common::{DAY, Fixture, NOW, id, info, locale};
use synordel_contracts::actions::{ActionDescriptor, Parameter};
use synordel_contracts::common::{Value, ValueType};
use synordel_contracts::intent::intent::{Step, Suggestion};
use synordel_interpreter::{
    Catalogue, Goal, Index, Misunderstanding, Proposal, World, advise, result_of, suggest,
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
    for end in whole.char_indices().map(|(at, _)| at).chain([whole.len()]) {
        let start = Instant::now();
        suggestions(&fixture, &whole[..end], "de-DE");
        let time = start.elapsed().as_micros();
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
    ] {
        let start = Instant::now();
        suggestions(&fixture, text, "de-DE");
        let time = start.elapsed().as_micros();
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
