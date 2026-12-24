//! Goals of the corpus with their expected plans.

mod common;

use common::{Fixture, Row, locale};
use synordel_contracts::common::{ObjectId, Value};
use synordel_i18n::{DateTime, Zone};
use synordel_interpreter::{COLLECTION, Proposal, items, step_of};

const GERMAN: &str = include_str!("corpus/german.txt");
const ENGLISH: &str = include_str!("corpus/english.txt");
const FRESH: &str = include_str!("corpus/fresh.txt");
const GERMAN_COLLECTIONS: &str = include_str!("corpus/collections-de.txt");
const ENGLISH_COLLECTIONS: &str = include_str!("corpus/collections-en.txt");

/// What the goals about collections need on top.
const MORE: &[Row] = &[
    ("Doppelt", COLLECTION, 90.0, 60.0, "", "", ""),
    ("Doppelt", COLLECTION, 80.0, 60.0, "", "", ""),
    ("Werkbank", COLLECTION, 90.0, 60.0, "", "", ""),
    ("Erste", "text/note", 5.0, 5.0, "Doppelt", "", ""),
    ("Zweite", "text/note", 6.0, 6.0, "Doppelt#2", "", ""),
    ("Hobel", "text/note", 7.0, 7.0, "Werkbank", "", ""),
    ("Romreise", "text/note", 8.0, 8.0, "", "", ""),
    ("Stromrechnung", "text/note", 9.0, 9.0, "", "", "Strom"),
    (
        "Packliste",
        "text/note",
        10.0,
        10.0,
        "",
        "",
        "Koffer für Rom",
    ),
    ("-Altes Projekt", "system/context", 40.0, 30.0, "", "", ""),
];

struct Case {
    focus: Option<String>,
    text: String,
    expected: String,
}

fn cases(source: &str) -> Vec<Case> {
    source
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (text, expected) = line.rsplit_once(" => ").unwrap_or_else(|| panic!("{line}"));
            let (focus, text) = match text.strip_prefix('[').and_then(|t| t.split_once("] ")) {
                Some((focus, text)) => (Some(focus.to_string()), text),
                None => (None, text),
            };
            Case {
                focus,
                text: text.into(),
                expected: expected.trim().into(),
            }
        })
        .collect()
}

/// A plan in the notation of the corpus, arguments and objects sorted.
fn show(plan: &Proposal, fixture: &Fixture) -> String {
    let name = |id: &ObjectId| match step_of(*id) {
        Some(step) => format!("#{step}"),
        None => fixture.index.get(*id).unwrap().name.clone(),
    };
    let value = |value: &Value| match value {
        Value::Text(text) => format!("\"{text}\""),
        Value::Int(number) => format!("{number}"),
        Value::Bool(value) => format!("{value}"),
        Value::Object(id) => name(id),
        Value::Time(time) => {
            let at = DateTime::new(*time, Zone::CentralEurope);
            let clock = match (at.hour, at.minute) {
                (0, 0) => String::new(),
                (hour, minute) => format!("T{hour:02}:{minute:02}"),
            };
            format!("@{}-{:02}-{:02}{clock}", at.year, at.month, at.day)
        }
        Value::List(items) => {
            let mut names: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Value::Object(id) => name(id),
                    other => format!("{other:?}"),
                })
                .collect();
            names.sort();
            format!("[{}]", names.join(", "))
        }
        other => format!("{other:?}"),
    };
    let steps: Vec<String> = plan
        .steps
        .iter()
        .map(|step| {
            let mut arguments: Vec<String> = step
                .arguments
                .iter()
                .map(|argument| format!("{}={}", argument.name, value(&argument.value)))
                .collect();
            arguments.sort();
            format!("{}({})", step.action, arguments.join(", "))
        })
        .collect();
    steps.join("; ")
}

/// The same order for what the corpus says. Its values have no `, name=`.
fn normal(expected: &str) -> String {
    let steps = expected.split("; ").map(|step| {
        let Some((action, arguments)) = step.split_once('(') else {
            return step.to_string();
        };
        let arguments = arguments.strip_suffix(')').unwrap();
        let mut parts: Vec<String> = Vec::new();
        for part in arguments.split(", ").filter(|part| !part.is_empty()) {
            let starts = part
                .split_once('=')
                .is_some_and(|(name, _)| name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
            match parts.last_mut() {
                Some(last) if !starts => *last += &format!(", {part}"),
                _ => parts.push(part.into()),
            }
        }
        for part in &mut parts {
            if let Some((name, list)) = part.split_once("=[") {
                let mut items: Vec<&str> = list.trim_end_matches(']').split(", ").collect();
                items.sort();
                *part = format!("{name}=[{}]", items.join(", "));
            }
        }
        parts.sort();
        format!("{action}({})", parts.join(", "))
    });
    steps.collect::<Vec<_>>().join("; ")
}

/// Runs all goals; returns the failures.
fn run(source: &str, language: &str, more: &[Row]) -> (usize, Vec<String>) {
    let fixture = Fixture::with(language, more);
    let cases = cases(source);
    let mut failures = Vec::new();
    for case in &cases {
        let focus = case.focus.as_ref().map(|name| fixture.ids[name]);
        let goal = fixture.goal(&case.text, focus, language);
        let result = fixture.read(&goal);
        let shown = match &result {
            Ok(plans) => show(&plans[0], &fixture),
            Err(_) => "-".into(),
        };
        if shown != normal(&case.expected) {
            let why = match &result {
                Ok(plans) => format!("{} plans, {}", plans.len(), plans[0].confidence),
                Err(why) => format!("{why:?}"),
            };
            failures.push(format!(
                "{}\n    expected {}\n    got      {shown} ({why})",
                case.text, case.expected
            ));
            continue;
        }
        if let Ok(plans) = result {
            for plan in plans {
                plan.check(&fixture.catalogue, locale(language))
                    .unwrap_or_else(|failure| panic!("{}: {failure}", case.text));
                assert!(
                    !plan.understanding.contains(['{', '[']),
                    "{}",
                    plan.understanding
                );
                let whole = plan.steps.iter().all(|step| !step.description.is_empty());
                assert!(whole, "{plan:?}");
            }
        }
    }
    (cases.len(), failures)
}

fn report(name: &str, source: &str, language: &str, least: f64) {
    report_in(name, source, language, &[], least);
}

fn report_in(name: &str, source: &str, language: &str, more: &[Row], least: f64) {
    let (count, failures) = run(source, language, more);
    let good = count - failures.len();
    let share = good as f64 / count as f64;
    println!(
        "{name}: {good} of {count} as expected ({:.1} %)",
        share * 100.0
    );
    for failure in &failures {
        println!("  {failure}");
    }
    assert!(
        share >= least,
        "{name}: {:.1} % is too little",
        share * 100.0
    );
}

#[test]
fn german() {
    report("German", GERMAN, "de-DE", 1.0);
}

#[test]
fn english() {
    report("English", ENGLISH, "en-US", 1.0);
}

#[test]
fn fresh() {
    report("Fresh", FRESH, "de-DE", 1.0);
}

/// The language of the interface does not decide what is understood.
#[test]
fn languages_mix() {
    report("English goals, German interface", ENGLISH, "de-DE", 0.97);
}

#[test]
fn collections_german() {
    report_in("Collections", GERMAN_COLLECTIONS, "de-DE", MORE, 1.0);
}

#[test]
fn collections_english() {
    report_in("Collections", ENGLISH_COLLECTIONS, "en-US", MORE, 1.0);
}

fn plans(fixture: &Fixture, text: &str) -> Vec<Proposal> {
    let goal = fixture.goal(text, None, "de-DE");
    fixture
        .read(&goal)
        .unwrap_or_else(|why| panic!("{text}: {why:?}"))
}

/// Every plan takes only out of a collection what is in it.
#[test]
fn collections_of_one_name_keep_their_own() {
    let fixture = Fixture::with("de-DE", MORE);
    for goal in [
        "Entferne alle Notizen aus Doppelt",
        "Entferne die Notiz aus Doppelt",
    ] {
        let plans = plans(&fixture, goal);
        assert_eq!(plans.len(), 2, "{goal}: {plans:#?}");
        for plan in plans {
            for step in plan.steps {
                let argument = |name: &str| {
                    let found = step.arguments.iter().find(|a| a.name == name);
                    found.unwrap().value.clone()
                };
                let Value::Object(collection) = argument("collection") else {
                    panic!("{step:?}");
                };
                let Value::Object(object) = argument("object") else {
                    panic!("{step:?}");
                };
                assert!(
                    fixture.index.contains(collection, object),
                    "{goal}: {step:?}"
                );
            }
        }
    }
}

#[test]
fn abridged_objects_can_be_listed() {
    let fixture = Fixture::new("de-DE");
    let plan = plans(&fixture, "Lösche alle Notizen aus Arbeit").remove(0);
    assert!(
        plan.understanding.contains("und 3 weitere"),
        "{}",
        plan.understanding
    );
    let lines = items(&plan.steps[0], &fixture.index, locale("de-DE"));
    assert_eq!(lines.len(), 4, "{lines:?}");
    for name in [
        "Tragflächen",
        "Strömungslehre",
        "Meeting Protokoll",
        "Flight Plan",
    ] {
        let line = lines.iter().find(|line| line.contains(name)).unwrap();
        assert!(line.contains("in „Arbeit“, geändert"), "{line}");
    }
}

/// Same name, place and minute: the sentences still differ.
#[test]
fn twins_read_differently() {
    let twin = ("Liste", "text/note", 3.0, 3.0, "Werkbank", "", "");
    let mut more = MORE.to_vec();
    more.extend([twin, twin]);
    let fixture = Fixture::with("de-DE", &more);
    let plans = plans(&fixture, "Lösche Liste");
    assert_eq!(plans.len(), 2, "{plans:#?}");
    assert_ne!(plans[0].understanding, plans[1].understanding);
    for plan in &plans {
        assert!(
            plan.understanding.contains("von 2 nach Erstellung"),
            "{}",
            plan.understanding
        );
    }
}

#[test]
fn more_than_four_are_counted() {
    let mut more = MORE.to_vec();
    for days in 1..=6 {
        let days = f64::from(days);
        more.push(("Skizze", "text/note", days, days, "", "", ""));
    }
    let fixture = Fixture::with("de-DE", &more);
    let found = plans(&fixture, "Lösche Skizze");
    assert_eq!(found.len(), 4);
    assert!(found.iter().all(|plan| plan.others == 2), "{found:#?}");
    let found = plans(&fixture, "Öffne Einkauf");
    assert!(found.iter().all(|plan| plan.others == 0));
}
