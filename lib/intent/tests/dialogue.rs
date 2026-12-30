//! Questions about unclear goals and goals that follow up on the last result.

#[allow(dead_code, reason = "shared with the corpus")]
mod common;

use core::pin::pin;
use core::task::{Context, Poll, Waker};

use common::{DAY, Fixture, NOW, Row};
use synordel_contracts::actions::Effect;
use synordel_contracts::common::{ObjectId, Value};
use synordel_i18n::Locale;
use synordel_interpreter::{
    Catalogue, Done, Goal, Index, Knowledge, Memory, Misunderstanding, Next, Proposal, Question,
    REMEMBERED, Rules, Search, Stale, Turn, World, advise, answer, converse, subjects, understand,
};

const MORE: &[Row] = &[
    ("Ideen", "text/note", 9.0, 9.0, "Archiv", "", "Solarofen"),
    ("Pflanzplan", "text/note", 3.0, 3.0, "Reisen", "", "Tomaten"),
    (
        "Einkaufsliste Balkon",
        "text/note",
        5.0,
        4.0,
        "",
        "",
        "Erde",
    ),
];

fn run<T>(work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    let mut cx = Context::from_waker(Waker::noop());
    match work.as_mut().poll(&mut cx) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("nothing to wait for"),
    }
}

struct Known(Fixture);

impl Knowledge for Known {
    fn look<R>(&self, with: impl FnOnce(&Index, &Catalogue) -> R) -> R {
        with(&self.0.index, &self.0.catalogue)
    }

    async fn search(&self, wanted: &Search) -> Vec<ObjectId> {
        self.0.search(wanted)
    }
}

struct Talk {
    known: Known,
    memory: Memory,
    language: &'static str,
    now: i64,
}

impl Talk {
    fn new(language: &'static str) -> Talk {
        Talk {
            known: Known(Fixture::with(language, MORE)),
            memory: Memory::default(),
            language,
            now: 0,
        }
    }

    fn id(&self, name: &str) -> ObjectId {
        self.known.0.ids[name]
    }

    fn name(&self, id: ObjectId) -> String {
        self.known.0.index.get(id).unwrap().name.clone()
    }

    fn goal<'a>(&self, text: &'a str, focus: Option<ObjectId>) -> Goal<'a> {
        self.known.0.goal(text, focus, self.language)
    }

    fn say(&self, text: &str) -> Turn {
        self.say_about(text, None)
    }

    fn say_about(&self, text: &str, focus: Option<ObjectId>) -> Turn {
        let goal = self.goal(text, focus);
        run(converse(&Rules, &self.known, &goal, &self.memory, self.now))
    }

    fn question(&self, text: &str) -> Question {
        match self.say(text) {
            Turn::Question(question) => question,
            turn => panic!("{text}: {turn:?}"),
        }
    }

    fn plan(&self, turn: Turn) -> Proposal {
        match turn {
            Turn::Plans(mut plans) => {
                assert_eq!(plans.len(), 1, "{plans:#?}");
                let locale = Locale::from_tag(self.language);
                plans[0].check(&self.known.0.catalogue, locale).unwrap();
                plans.remove(0)
            }
            turn => panic!("{turn:?}"),
        }
    }

    /// The answer, read through like a new goal where it is one.
    fn reply(&self, question: &Question, choice: Option<usize>, words: &str) -> Turn {
        let fixture = &self.known.0;
        let world = World {
            index: &fixture.index,
            catalogue: &fixture.catalogue,
            searches: &Default::default(),
        };
        match answer(question, choice, words, &world) {
            Next::Plans(plans) => Turn::Plans(plans),
            Next::Read(text, given) => {
                let goal = self.goal(&text, None);
                run(understand(&Rules, &self.known, &goal, &given))
            }
            Next::Cancel => Turn::Cancelled,
            Next::Other => Turn::Question(question.clone()),
        }
    }

    /// What the plan has done, as the service notes it.
    fn carried_out(&mut self, plan: &Proposal, undo: u64) {
        let results: Vec<Value> = plan.steps.iter().map(|_| Value::None).collect();
        let found = plan.steps.iter().zip(results).map(|(step, result)| {
            match (step.effect, &step.arguments[..]) {
                (Effect::Observe, [list]) => list.value.clone(),
                _ => result,
            }
        });
        let results: Vec<Value> = found.collect();
        let done = Done {
            objects: subjects(&plan.steps, &results, &self.known.0.catalogue),
            steps: plan.steps.clone(),
            undo,
        };
        self.memory.remember(done, self.now);
    }

    fn reason(&self, text: &str, turn: Turn) -> (String, usize) {
        let Turn::Not(why) = turn else {
            panic!("{text}: {turn:?}");
        };
        let fixture = &self.known.0;
        let world = World {
            index: &fixture.index,
            catalogue: &fixture.catalogue,
            searches: &Default::default(),
        };
        let (reason, suggestions) = advise(&self.goal(text, None), &world, &why);
        (reason, suggestions.len())
    }
}

/// The names of the objects the first step is about.
fn about(talk: &Talk, plan: &Proposal) -> Vec<String> {
    let mut all = Vec::new();
    for argument in &plan.steps[0].arguments {
        match &argument.value {
            Value::Object(id) => all.push(talk.name(*id)),
            Value::List(items) => all.extend(items.iter().filter_map(|item| match item {
                Value::Object(id) => Some(talk.name(*id)),
                _ => None,
            })),
            _ => {}
        }
    }
    all
}

fn text_of(plan: &Proposal, name: &str) -> String {
    let found = plan.steps[0].arguments.iter().find(|a| a.name == name);
    match found.map(|a| &a.value) {
        Some(Value::Text(text)) => text.clone(),
        other => panic!("{other:?}"),
    }
}

fn object_of(plan: &Proposal, name: &str) -> ObjectId {
    let found = plan.steps[0].arguments.iter().find(|a| a.name == name);
    match found.map(|a| &a.value) {
        Some(Value::Object(id)) => *id,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_name_of_two_objects_is_asked_about() {
    let talk = Talk::new("de-DE");
    let question = talk.question("Öffne Ideen");
    assert_eq!(question.text, "Welches „Ideen“ meinst du?");
    assert_eq!(question.choices.len(), 2);
    assert!(!question.free);
    let details: Vec<&str> = question.choices.iter().map(|c| c.detail.as_str()).collect();
    assert!(
        details.iter().any(|d| d.contains("in „Archiv“")),
        "{details:?}"
    );
    assert!(
        details.iter().all(|d| d.starts_with("Notiz")),
        "{details:?}"
    );

    let (old, new) = (talk.id("Ideen#2"), talk.id("Ideen"));
    let at = |id| question.choices.iter().position(|c| c.object == Some(id));
    let opened = |turn| object_of(&talk.plan(turn), "object");
    for (words, expected) in [
        ("die aus dem Archiv", old),
        ("Archiv", old),
        ("die neuere", new),
        ("die ältere", old),
    ] {
        assert_eq!(
            opened(talk.reply(&question, None, words)),
            expected,
            "{words}"
        );
    }
    assert_eq!(opened(talk.reply(&question, at(old), "")), old);
    let first = question.choices[0].object.unwrap();
    let second = question.choices[1].object.unwrap();
    for (words, expected) in [
        ("die erste", first),
        ("die zweite", second),
        ("2", second),
        ("the last one", second),
    ] {
        assert_eq!(
            opened(talk.reply(&question, None, words)),
            expected,
            "{words}"
        );
    }
    for words in ["nein", "doch nicht", "keine", "cancel"] {
        assert_eq!(
            talk.reply(&question, None, words),
            Turn::Cancelled,
            "{words}"
        );
    }
    // Neither of them, nor both: asked again, nothing is guessed.
    for words in ["die blaue", "die Notiz", "vielleicht", "3"] {
        let turn = talk.reply(&question, None, words);
        assert_eq!(turn, Turn::Question(question.clone()), "{words}");
    }
}

#[test]
fn a_missing_object_is_asked_about() {
    let mut talk = Talk::new("en-US");
    let gone = talk.id("Shopping List");
    talk.known.0.index.remove(gone);
    let question = talk.question("add coffee to my shopping list");
    assert!(question.free);
    assert_eq!(question.choices[0].title, "Einkaufsliste Balkon");
    for (choice, words) in [(Some(0), ""), (None, "the first one"), (None, "Balkon")] {
        let plan = talk.plan(talk.reply(&question, choice, words));
        assert_eq!(plan.steps[0].action, "object.append", "{words}");
        assert_eq!(object_of(&plan, "object"), talk.id("Einkaufsliste Balkon"));
        assert_eq!(text_of(&plan, "text"), "coffee");
    }
    // Another object than one of those offered.
    let plan = talk.plan(talk.reply(&question, None, "Pflanzplan"));
    assert_eq!(object_of(&plan, "object"), talk.id("Pflanzplan"));
}

#[test]
fn a_missing_name_is_asked_for() {
    let talk = Talk::new("de-DE");
    let question = talk.question("Benenne Pflanzplan um");
    assert_eq!(question.text, "Umbenennen: Wie soll es heißen?");
    assert!(question.choices.is_empty() && question.free);
    let plan = talk.plan(talk.reply(&question, None, "Beetplan"));
    assert_eq!(plan.steps[0].action, "object.rename");
    assert_eq!(object_of(&plan, "object"), talk.id("Pflanzplan"));
    assert_eq!(text_of(&plan, "name"), "Beetplan");
    assert_eq!(talk.reply(&question, None, "abbrechen"), Turn::Cancelled);

    let question = talk.question("Erstelle eine Sammlung");
    let plan = talk.plan(talk.reply(&question, None, "Balkon"));
    assert_eq!(plan.steps[0].action, "collection.create");
    assert_eq!(text_of(&plan, "name"), "Balkon");
}

#[test]
fn a_missing_target_is_asked_for() {
    let talk = Talk::new("de-DE");
    let question = talk.question("Lege Pflanzplan in eine Sammlung");
    assert!(
        question
            .choices
            .iter()
            .all(|c| c.detail.starts_with("Sammlung"))
    );
    let plan = talk.plan(talk.reply(&question, None, "Archiv"));
    assert_eq!(plan.steps[0].action, "collection.add");
    assert_eq!(object_of(&plan, "collection"), talk.id("Archiv"));

    // Never the object in view without being said.
    let turn = talk.say_about("lösche", Some(talk.id("Pflanzplan")));
    let Turn::Question(question) = turn else {
        panic!("{turn:?}");
    };
    let plan = talk.plan(talk.reply(&question, Some(0), ""));
    assert_eq!(plan.steps[0].action, "object.discard");
}

fn moved(talk: &mut Talk) {
    let plan = talk.plan(talk.say("Zeige alle Notizen aus Arbeit"));
    let arbeit = [
        "Meeting Protokoll",
        "Flight Plan",
        "Strömungslehre",
        "Tragflächen",
    ];
    let found: Vec<Value> = arbeit.map(|n| Value::Object(talk.id(n))).into();
    let done = Done {
        objects: subjects(&plan.steps, &[Value::List(found)], &talk.known.0.catalogue),
        steps: plan.steps.clone(),
        undo: 0,
    };
    talk.memory.remember(done, talk.now);
}

#[test]
fn what_is_said_next_is_about_the_last_result() {
    let mut talk = Talk::new("de-DE");
    moved(&mut talk);
    let shown = talk.memory.last(talk.now).unwrap().objects.clone();
    let shown: Vec<String> = shown.iter().map(|id| talk.name(*id)).collect();
    let mut all = shown.clone();
    all.sort();
    assert_eq!(all.len(), 4);

    for text in [
        "und jetzt in die Sammlung Archiv",
        "in die Sammlung Archiv",
        "Lege sie in die Sammlung Archiv",
    ] {
        let plan = talk.plan(talk.say(text));
        assert_eq!(plan.steps[0].action, "collection.add", "{text}");
        let mut objects = about(&talk, &plan);
        objects.retain(|name| name != "Archiv");
        objects.sort();
        assert_eq!(objects, all, "{text}");
        // Shown before it changes anything.
        assert!(plan.confidence < 90, "{text}: {}", plan.confidence);
    }
    let plan = talk.plan(talk.say("und löschen"));
    assert_eq!(plan.steps[0].action, "object.discard");
    assert_eq!(about(&talk, &plan).len(), 4);
    assert!(plan.confidence < 90);

    let plan = talk.plan(talk.say("nur die ersten zwei"));
    assert_eq!(plan.steps[0].action, "object.find");
    assert_eq!(about(&talk, &plan), shown[..2]);
}

#[test]
fn a_change_is_cut_down_or_taken_back() {
    let mut talk = Talk::new("de-DE");
    let plan = talk.plan(talk.say("Lege alle Notizen aus Arbeit in die Sammlung Archiv"));
    talk.carried_out(&plan, 7);

    let Turn::Replace { run, undo, shown } = talk.say("nur die ersten zwei") else {
        panic!("not replaced");
    };
    assert_eq!(undo, 7);
    assert!(shown.confidence < 90);
    let objects: Vec<Vec<String>> = run
        .iter()
        .map(|step| {
            let plan = Proposal {
                steps: vec![step.clone()],
                ..shown.clone()
            };
            about(&talk, &plan)
        })
        .collect();
    let changed: usize = objects.iter().map(|o| o.len() - 1).sum();
    assert_eq!(changed, 2, "{objects:?}");

    for text in ["doch nicht", "never mind", "Nee, doch nicht."] {
        let Turn::Replace { run, undo, shown } = talk.say(text) else {
            panic!("{text}");
        };
        assert_eq!((run.len(), undo), (0, 7), "{text}");
        assert!(shown.understanding.starts_with("Rückgängig:"));
        assert_eq!(shown.steps[0].action, "system.undo");
    }
}

#[test]
fn an_object_named_again_is_not_only_referred_to() {
    let mut talk = Talk::new("de");
    let goal = "markiere Pflanzplan mit wichtig";
    let alone = talk.plan(talk.say(goal));
    talk.carried_out(&alone, 1);
    let again = talk.plan(talk.say(goal));
    assert_eq!(again.confidence, alone.confidence);
}

#[test]
fn what_cannot_be_taken_back_is_said() {
    let mut talk = Talk::new("de-DE");
    moved(&mut talk);
    let turn = talk.say("doch nicht");
    assert_eq!(turn, Turn::Not(Misunderstanding::NotTakenBack));
}

#[test]
fn after_a_while_or_elsewhere_nothing_is_referred_to() {
    let follow_ups = [
        "und jetzt in die Sammlung Archiv",
        "nur die ersten zwei",
        "doch nicht",
        "lösche sie",
    ];
    let mut talk = Talk::new("de-DE");
    let check = |talk: &Talk, why: Stale, told: &str| {
        for text in follow_ups {
            let turn = talk.say(text);
            assert_eq!(turn, Turn::Not(Misunderstanding::Forgotten(why)), "{text}");
            let (reason, suggestions) = talk.reason(text, turn);
            assert!(reason.contains(told), "{text}: {reason}");
            assert_eq!(suggestions, 0);
        }
    };
    check(&talk, Stale::Nothing, "kein letztes Ergebnis");
    moved(&mut talk);
    talk.now = REMEMBERED - 1;
    talk.plan(talk.say("nur die ersten zwei"));
    talk.now = REMEMBERED;
    check(&talk, Stale::Old, "zehn Minuten");
    talk.now = 0;
    talk.memory.move_on();
    check(&talk, Stale::Moved, "Kontext");

    // With an object in view `sie` can still mean that one.
    let focus = talk.id("Pflanzplan");
    let plan = talk.plan(talk.say_about("lösche sie", Some(focus)));
    assert_eq!(object_of(&plan, "object"), focus);
}

#[test]
fn a_goal_of_its_own_is_not_about_the_last_result() {
    let mut talk = Talk::new("de-DE");
    moved(&mut talk);
    let plan = talk.plan(talk.say("und jetzt öffne den Pflanzplan"));
    assert_eq!(object_of(&plan, "object"), talk.id("Pflanzplan"));
    let focus = talk.id("Pflanzplan");
    let plan = talk.plan(talk.say_about("Lösche diese Notiz", Some(focus)));
    assert_eq!(object_of(&plan, "object"), focus);
}

#[test]
fn what_does_not_exist_is_said_without_suggestions() {
    let talk = Talk::new("de-DE");
    for (text, told) in [
        ("sperre den Bildschirm", "den Bildschirm sperren"),
        ("mach einen Screenshot", "ein Bildschirmfoto machen"),
        ("lock the screen please", "den Bildschirm sperren"),
    ] {
        let turn = talk.say(text);
        let (reason, suggestions) = talk.reason(text, turn);
        assert!(reason.contains(told), "{text}: {reason}");
        assert_eq!(suggestions, 0, "{text}");
    }
}

/// The sentences of the product review on the issue.
#[test]
fn questions_about_one_object_and_about_changes() {
    let talk = Talk::new("de-DE");
    let plan = talk.plan(talk.say("was steht im Pflanzplan"));
    assert_eq!(plan.steps[0].action, "object.open");

    let plan = talk.plan(talk.say("zeig mir was sich seit gestern geändert hat"));
    assert_eq!(plan.steps[0].action, "object.find");
    let [from] = &plan.steps[0].arguments[..] else {
        panic!("{:?}", plan.steps[0].arguments);
    };
    assert_eq!(from.name, "from");
    let Value::Time(since) = from.value else {
        panic!("{from:?}");
    };
    assert!(NOW - since < 2 * DAY);

    let goal = "schreib in die notiz Pflanzplan dass die tomaten gegossen werden müssen";
    let plan = talk.plan(talk.say(goal));
    assert_eq!(plan.steps[0].action, "object.append");
    assert_eq!(text_of(&plan, "text"), "die tomaten gegossen werden müssen");
    assert_eq!(object_of(&plan, "object"), talk.id("Pflanzplan"));
}

/// “Nothing found” reads like a lost object: a sentence is no search.
#[test]
fn a_sentence_is_no_search_and_no_name() {
    let talk = Talk::new("de-DE");
    for text in [
        "zeige mir was im Speicher passiert wenn ich eine Datei lösche",
        "was ist mit dem zweiten Objekt gemeint",
        "search for guest ideas for presents",
    ] {
        let turn = talk.say(text);
        let (reason, _) = talk.reason(text, turn);
        assert!(
            reason.starts_with("Das habe ich nicht verstanden"),
            "{text}: {reason}"
        );
    }
    // A new name that only says what for is asked for.
    let question = talk.question("make a folder for my thesis papers");
    assert!(question.free && question.text.ends_with("Wie soll es heißen?"));
}

/// The last result is this list, as a search shows it.
fn listed(talk: &mut Talk, names: &[&str]) {
    let plan = talk.plan(talk.say("Zeige alle Notizen"));
    let done = Done {
        objects: names.iter().map(|name| talk.id(name)).collect(),
        steps: plan.steps,
        undo: 0,
    };
    talk.memory.remember(done, talk.now);
}

const LIST: [&str; 4] = [
    "Flight Plan",
    "Meeting Protokoll",
    "Strömungslehre",
    "Tragflächen",
];

#[test]
fn a_position_is_one_of_the_last_result_and_shown_first() {
    let mut talk = Talk::new("de-DE");
    listed(&mut talk, &LIST);
    for (text, expected) in [
        ("lösche die erste", &LIST[..1]),
        ("lösche die zweite", &LIST[1..2]),
        ("lösche die letzte", &LIST[3..]),
        ("die erste löschen", &LIST[..1]),
        ("lösche nur die ersten zwei", &LIST[..2]),
        ("lösche alle außer der ersten", &LIST[1..]),
        ("delete the last one", &LIST[3..]),
        ("delete all but the first", &LIST[1..]),
        ("delete them all", &LIST[..]),
        ("lösche die erste Notiz", &LIST[..1]),
    ] {
        let plan = talk.plan(talk.say(text));
        assert_eq!(plan.steps[0].action, "object.discard", "{text}");
        assert_eq!(about(&talk, &plan), expected, "{text}");
        assert!(plan.confidence < 90, "{text}: {}", plan.confidence);
    }
    // By age within the result, never outside it.
    let mut by_age: Vec<&str> = LIST.to_vec();
    by_age.sort_by_key(|name| talk.known.0.index.get(talk.id(name)).unwrap().modified);
    let plan = talk.plan(talk.say("und die ältesten zwei löschen"));
    let mut meant = about(&talk, &plan);
    meant.sort();
    let mut expected = by_age[..2].to_vec();
    expected.sort();
    assert_eq!(meant, expected);
    assert!(plan.confidence < 90);
}

#[test]
fn a_position_in_no_list_changes_nothing() {
    let mut talk = Talk::new("de-DE");
    let nothing = Turn::Not(Misunderstanding::Forgotten(Stale::Nothing));
    for text in ["lösche die erste", "delete all but the first"] {
        assert_eq!(talk.say(text), nothing, "{text}");
    }
    listed(&mut talk, &LIST);
    talk.now = REMEMBERED;
    let old = Turn::Not(Misunderstanding::Forgotten(Stale::Old));
    assert_eq!(talk.say("lösche die erste"), old);
}

#[test]
fn words_that_only_point_are_no_missing_name() {
    let mut talk = Talk::new("de-DE");
    let texts = [
        "lösche nur die ersten zwei",
        "lösche die anderen",
        "lösche alle anderen",
        "lösche davon die Bilder",
        "delete them all",
        "delete the others",
        "and everything else too",
        "lösche die anderen beiden",
        "lösche die erste wieder",
        "lösche nummer eins",
        "lösche die oberste",
    ];
    for text in texts {
        let turn = talk.say(text);
        assert!(matches!(turn, Turn::Not(_)), "{text}: {turn:?}");
    }
    // No object is offered for them.
    for text in texts {
        assert!(!matches!(talk.say(text), Turn::Question(_)), "{text}");
    }
    listed(&mut talk, &LIST);
    for text in texts {
        match talk.say(text) {
            Turn::Not(_) => {}
            turn => {
                let plan = talk.plan(turn);
                assert!(plan.confidence < 90, "{text}: {plan:?}");
                let meant = about(&talk, &plan);
                assert!(meant.iter().all(|n| LIST.contains(&n.as_str())), "{text}");
            }
        }
    }
}

#[test]
fn after_a_move_into_a_new_collection_it_is_about_what_was_moved() {
    let mut talk = Talk::new("de-DE");
    let plan = talk.plan(talk.say("Lege alle Notizen aus Arbeit in die Sammlung Fundus"));
    assert_eq!(plan.steps[0].action, "collection.create");
    let added = plan.steps[1].clone();
    let new = ObjectId { bytes: [0xee; 16] };
    let results = [Value::Object(new), Value::None];
    let objects = subjects(&plan.steps, &results, &talk.known.0.catalogue);
    let moved: Vec<String> = objects.iter().map(|id| talk.name(*id)).collect();
    assert_eq!(moved.len(), 4, "{moved:?}");
    // A plan that only creates is about the new object.
    let created = subjects(&plan.steps[..1], &results[..1], &talk.known.0.catalogue);
    assert_eq!(created, [new]);

    let done = Done {
        objects,
        steps: plan.steps.clone(),
        undo: 7,
    };
    talk.memory.remember(done, talk.now);
    let discard = talk.plan(talk.say("lösche sie"));
    assert_eq!(about(&talk, &discard), moved);

    let Turn::Replace { run, undo, .. } = talk.say("nur die ersten zwei") else {
        panic!("not replaced");
    };
    assert_eq!((run.len(), undo), (2, 7));
    assert_eq!(run[0], plan.steps[0]);
    let collection = |step: &synordel_contracts::intent::intent::Step| {
        step.arguments
            .iter()
            .find(|a| a.name == "collection")
            .cloned()
    };
    assert_eq!(collection(&run[1]), collection(&added));
    let Value::List(kept) = &run[1].arguments[0].value else {
        panic!("{:?}", run[1].arguments);
    };
    let kept: Vec<String> = kept
        .iter()
        .map(|item| match item {
            Value::Object(id) => talk.name(*id),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(kept, moved[..2]);
}

#[test]
fn a_position_with_its_own_description_is_a_goal_of_its_own() {
    let mut talk = Talk::new("de-DE");
    let goal = "lösche die ersten zwei Notizen aus Arbeit";
    let alone = talk.plan(talk.say(goal));
    listed(&mut talk, &["Pflanzplan"]);
    let turn = talk.say(goal);
    assert_eq!(about(&talk, &talk.plan(turn)), about(&talk, &alone));

    listed(&mut talk, &LIST);
    let plan = talk.plan(talk.say("die letzten zwei in die Sammlung Archiv"));
    assert_eq!(plan.steps[0].action, "collection.add");
    assert!(plan.confidence < 90);
}

/// Positions worded with words no list has, German and English.
const WORDED: &[&str] = &[
    "lösche die erste jetzt",
    "die erste kann weg",
    "die erste soll weg",
    "die erste muss weg",
    "die letzte kann weg",
    "throw the first one away",
    "lösche die alle",
    "lösche die erste sofort",
    "lösche die erste endlich",
    "die erste darf verschwinden",
    "die erste brauche ich nimmer",
    "die erste kannst du wegschmeißen",
    "hau die letzte raus",
    "schmeiß die zweite in die Tonne",
    "die oberste kann weg",
    "meine erste kann weg",
    "lösche die erste aus der Liste",
    "lösche die erste von denen",
    "get rid of the first one right away",
    "the first one can go",
    "throw the last one out",
    "chuck the second one, would you",
    "delete the first straightaway",
    "bin the top one",
    "delete the all of it",
    "hake die erste jetzt ab",
    "erste kann weg",
    "lösche erste endlich",
    "letzte darf verschwinden",
    "get rid of first one now",
];

#[test]
fn a_position_in_other_words_stays_in_the_list_or_is_not_understood() {
    for language in ["de-DE", "en-US"] {
        let mut talk = Talk::new(language);
        for text in WORDED {
            match talk.say(text) {
                Turn::Not(_) => {}
                Turn::Plans(plans) => assert!(
                    plans
                        .iter()
                        .all(|plan| plan.max_effect() == Effect::Observe),
                    "without a list: {text}: {plans:?}"
                ),
                turn => panic!("without a list: {text}: {turn:?}"),
            }
        }
        listed(&mut talk, &LIST);
        for text in WORDED {
            match talk.say(text) {
                Turn::Not(_) => {}
                turn => {
                    let plan = talk.plan(turn);
                    if plan.max_effect() != Effect::Observe {
                        assert!(plan.confidence < 90, "{text}: {plan:?}");
                        let meant = about(&talk, &plan);
                        let inside = meant.iter().all(|n| LIST.contains(&n.as_str()));
                        assert!(inside, "{text}: {meant:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_filler_beside_a_position_still_means_the_list() {
    let mut talk = Talk::new("de-DE");
    listed(&mut talk, &LIST);
    for (text, expected) in [
        ("lösche die erste jetzt", &LIST[..1]),
        ("lösche die alle", &LIST[..]),
    ] {
        let plan = talk.plan(talk.say(text));
        assert_eq!(about(&talk, &plan), expected, "{text}");
        assert!(plan.confidence < 90);
    }
}

#[test]
fn a_noun_after_a_position_is_a_description() {
    let mut talk = Talk::new("de-DE");
    let goals = [
        "lösche die neueste Besprechung",
        "lösche die Notizen der letzten Woche",
        "lösche die ersten zwei Notizen aus Arbeit",
        "mach die letzte Aktion rückgängig",
        "hol die letzte Version von Ideen zurück",
        "lösche alle Notizen mit Ausnahme der letzten drei",
        "lösche alle bis auf die neueste und die älteste Notiz",
    ];
    let alone: Vec<Turn> = goals.iter().map(|text| talk.say(text)).collect();
    listed(&mut talk, &["Pflanzplan"]);
    for (text, alone) in goals.iter().zip(alone) {
        if matches!(alone, Turn::Plans(_)) {
            assert_eq!(talk.say(text), alone, "{text}");
        }
    }
}

/// The names a new system has, function words and all.
const SAMPLE: &[Row] = &[
    ("Willkommen bei Synordel", "text/note", 1.0, 1.0, "", "", ""),
    ("Tastatur im Überblick", "text/note", 1.0, 1.0, "", "", ""),
    (
        "Das Zeichen von Synordel",
        "image/png",
        1.0,
        1.0,
        "",
        "",
        "",
    ),
    ("Idee für den Balkon", "text/note", 1.0, 1.0, "", "", ""),
    ("Skizze vom Balkon", "image/png", 1.0, 1.0, "", "", ""),
    ("Jetzt oder nie", "text/note", 1.0, 1.0, "", "", ""),
    ("Nie mehr wieder heute", "text/note", 1.0, 1.0, "", "", ""),
];

/// Nothing changes, or only what the list holds and only after a preview.
fn stays_in(talk: &Talk, text: &str, list: &[&str]) {
    match talk.say(text) {
        Turn::Not(_) | Turn::Question(_) => {}
        turn => {
            let plan = talk.plan(turn);
            if plan.max_effect() != Effect::Observe {
                let meant = about(talk, &plan);
                let inside = meant.iter().all(|n| list.contains(&n.as_str()));
                assert!(inside && plan.confidence < 90, "{text}: {meant:?} {plan:?}");
            }
        }
    }
}

#[test]
fn words_of_names_and_a_noun_alone_describe_nothing() {
    let mut talk = Talk::new("de-DE");
    talk.known = Known(Fixture::with("de-DE", &[MORE, SAMPLE].concat()));
    let texts = [
        "lösche die erste für immer",
        "lösche die erste im Nu",
        "die erste den Bach runter",
        "lösche die erste vom Fleck weg",
        "die erste Notiz kann weg",
        "die erste Notiz kann jetzt weg",
        "die erste Notiz kann heute weg",
        "die erste Notiz kann diese Woche weg",
        "die erste Notiz muss noch diesen Monat weg",
        "die erste Notiz brauche ich nie mehr",
        "die erste Notiz darf für immer verschwinden",
        "lösche die erste Notiz wieder",
        "hau die letzte Notiz raus",
        "throw the first note away",
        "das erste Bild kann weg",
    ];
    // With no list, a noun is all there is to go by.
    for text in texts.iter().filter(|text| !text.contains("Notiz")) {
        if !text.contains("Bild") && !text.contains("note") {
            stays_in(&talk, text, &[]);
        }
    }
    let list = ["Pflanzplan", "Strömungslehre", "Skizze vom Balkon"];
    listed(&mut talk, &list);
    for text in texts {
        stays_in(&talk, text, &list);
    }
    for text in [
        "lösche die erste Notiz",
        "lösche die erste Notiz bitte",
        "verschiebe die erste Notiz in die Sammlung Archiv",
        "lege die erste Notiz in die Sammlung Archiv",
    ] {
        let plan = talk.plan(talk.say(text));
        assert_eq!(
            about(&talk, &plan).first().unwrap(),
            list[0],
            "{text} {plan:?}"
        );
        assert!(plan.confidence < 90, "{text}");
    }
}

#[test]
fn a_noun_with_a_description_of_its_own_keeps_its_goal() {
    let mut talk = Talk::new("de-DE");
    let goals = [
        "lösche die ersten zwei Notizen aus Arbeit",
        "lösche die erste Notiz aus der Sammlung Reisen",
        "lösche die erste Notiz in Reisen",
        "lösche die neueste Notiz von gestern",
        "lösche die erste Notiz Pflanzplan",
        "lösche die ersten zwei Notizen ohne Schlagwort",
        "lösche die neueste Notiz älter als eine Woche",
        "verschiebe die drei größten Objekte und die Notizen ohne Schlagwort nach Archiv",
    ];
    let alone: Vec<Turn> = goals.iter().map(|text| talk.say(text)).collect();
    listed(&mut talk, &["Flight Plan", "Meeting Protokoll"]);
    for (text, alone) in goals.iter().zip(alone) {
        assert_eq!(talk.say(text), alone, "{text}");
    }
}
