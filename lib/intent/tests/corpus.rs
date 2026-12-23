//! Goals of the corpus with their expected plans.

mod common;

use common::{Fixture, locale};
use synordel_contracts::common::{ObjectId, Value};
use synordel_i18n::{DateTime, Zone};
use synordel_interpreter::{Proposal, step_of};

const GERMAN: &str = include_str!("corpus/german.txt");
const ENGLISH: &str = include_str!("corpus/english.txt");
const FRESH: &str = include_str!("corpus/fresh.txt");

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
fn run(source: &str, language: &str) -> (usize, Vec<String>) {
    let fixture = Fixture::new(language);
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
    let (count, failures) = run(source, language);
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
