//! Lines and what they do, without an interface.

mod common;

use std::rc::Rc;

use common::{Fake, NOW, all_actions};
use synordel_appkit::contracts::actions::Effect;
use synordel_appkit::contracts::common::Value;
use synordel_console::complete::{accept, complete};
use synordel_console::data::Data;
use synordel_console::run::{Failure, Output, Session, Surroundings};
use synordel_i18n::{Language, Locale, Zone};
use synordel_rt::exec::block_on;

const DE: Locale = Locale::new(Language::German).zone(Zone::CentralEurope);

struct Bench {
    world: Rc<Fake>,
    session: Session,
}

impl Bench {
    fn new() -> Bench {
        let world = Rc::new(Fake::default());
        Bench {
            session: Session::new(world.clone()),
            world,
        }
    }

    fn try_run(&self, line: &str) -> Result<Output, Failure> {
        let around = Surroundings {
            locale: DE,
            now: NOW,
            actions: all_actions(),
        };
        block_on(self.session.run(line, &around))
    }

    fn run(&self, line: &str) -> Output {
        self.try_run(line)
            .unwrap_or_else(|failure| panic!("{line}: {}", failure.text))
    }

    /// The first column of the resulting table.
    fn names(&self, line: &str) -> Vec<String> {
        let output = self.run(line);
        let Data::Table(table) = output.data else {
            panic!("{line}: {:?}", output.data);
        };
        let name = |row: &synordel_console::data::Row| match &row.cells[0] {
            Value::Text(text) => text.clone(),
            other => format!("{other:?}"),
        };
        table.rows.iter().map(name).collect()
    }

    /// The sentence of a failure and the part of the line it blames.
    fn failure(&self, line: &str) -> (String, String) {
        let failure = self.try_run(line).expect_err(line);
        let span = failure.span.map_or(String::new(), |span| line[span].into());
        (failure.text, span)
    }

    fn calls(&self) -> Vec<String> {
        self.world.calls.borrow().clone()
    }
}

#[test]
fn objects_flow_through_a_chain_into_an_action() {
    let bench = Bench::new();
    let line = "objects kind:text/note | sort modified | take 3 | object.tag tag:wichtig";
    let output = bench.run(line);
    assert_eq!(bench.calls(), ["object.tag tag=wichtig object=#5+#1+#2"]);
    assert_eq!(output.reports.len(), 1);
    assert_eq!(output.data, Data::Nothing, "the table is not shown again");
    // The objects go on behind an action.
    bench.run("objects Packliste | object.tag tag:a | object.tag b");
    assert_eq!(
        bench.calls()[1..],
        ["object.tag tag=a object=#2", "object.tag tag=b object=#2"]
    );
}

#[test]
fn tables_are_filtered_and_sorted_by_type() {
    let bench = Bench::new();
    let names = |line: &str| bench.names(line);
    assert_eq!(names("objects | where size > 1MB"), ["Tram 28"]);
    assert_eq!(names("objects | where size>1MB"), ["Tram 28"]);
    assert_eq!(names("objekte | wo kind = Sammlung"), ["Reise"]);
    assert_eq!(
        names("objects kind:notiz | where tags = wichtig | sort name"),
        ["Ideen für Lissabon", "Notizen zum Kernel"]
    );
    assert_eq!(
        names("objects | where modified > gestern | sort name"),
        ["Einkauf", "Ideen für Lissabon", "Packliste"]
    );
    assert_eq!(
        names("objects | where modified > 3h"),
        ["Einkauf", "Ideen für Lissabon"]
    );
    assert_eq!(
        names("objects tag:arbeit | sort size | take 1"),
        ["Notizen zum Kernel"]
    );
    assert_eq!(
        names("objects tag:arbeit | sort size order:up | skip 1"),
        ["Notizen zum Kernel"]
    );
    assert_eq!(names("objects packliste | versions | take 1").len(), 1);
    assert_eq!(names("components | where state = ausgefallen"), ["Absicht"]);
    assert_eq!(
        names("components | sort memory | select id,memory | take 2"),
        ["compositor", "storage"]
    );
    assert_eq!(
        names("objects tag:arbeit | sort size up | take 1"),
        ["Protokoll Teamtreffen"]
    );
    assert_eq!(names("objects doppelt | reverse").len(), 2);
    assert_eq!(names("log level:warnings").len(), 2);
    assert_eq!(names("log display").len(), 2);
    assert_eq!(names("log from:xhci").len(), 1);
    assert_eq!(names("log from:x").len(), 0);
    assert_eq!(names("relations Einkauf"), ["Reise", "Tram 28"]);
    let inside = names("relations Einkauf | where relation = \"liegt in\"");
    assert_eq!(inside, ["Reise"]);
}

#[test]
fn numbers_and_values() {
    let bench = Bench::new();
    let value = |line: &str| bench.run(line).data;
    assert_eq!(value("objects | count"), Data::Value(Value::Int(9)));
    assert_eq!(
        value("objects Tram | get size"),
        Data::Value(Value::Int(4_200_000))
    );
    let Data::Facts(sum) = value("objects tag:reise | sum size") else {
        panic!()
    };
    assert_eq!(sum[0].value, Value::Int(4_204_300));
    assert_eq!(value("status | get processors"), Data::Value(Value::Int(4)));
    assert_eq!(
        value("store | get used"),
        Data::Value(Value::Int(4_240_000))
    );
    let Data::Text(text) = value("read Einkauf") else {
        panic!()
    };
    assert!(text.starts_with("Objekt 5"));
    assert_eq!(
        bench.run("objects | copy").copy.unwrap().lines().count(),
        10
    );
}

#[test]
fn an_action_for_one_object_runs_for_each() {
    let bench = Bench::new();
    let output = bench.run("objects tag:arbeit | object.rename name:Alt");
    assert_eq!(
        bench.calls(),
        [
            "object.rename name=Alt object=#6",
            "object.rename name=Alt object=#7"
        ]
    );
    assert_eq!(output.undo, [1, 2]);
    bench.run("undo");
    assert_eq!(
        *bench.world.undone.borrow(),
        [2, 1],
        "the last change first"
    );
    let (text, _) = bench.failure("undo");
    assert_eq!(
        text,
        "In dieser Konsole gibt es nichts rückgängig zu machen."
    );
}

#[test]
fn a_preview_changes_nothing() {
    let bench = Bench::new();
    let output = bench.run("preview objects tag:reise | object.erase");
    assert!(output.reports[0].preview);
    assert_eq!(output.reports[0].effect, Effect::Irreversible);
    assert_eq!(
        output.reports[0].text,
        "Würde ausführen: object.erase object=#1+#2+#4"
    );
    assert!(bench.calls().is_empty() && output.undo.is_empty());
}

#[test]
fn variables_keep_values_with_their_type() {
    let bench = Bench::new();
    let note = bench.run("alt = objects tag:arbeit").note.unwrap();
    assert_eq!(note, "$alt: 2 Einträge");
    assert_eq!(
        bench.names("$alt | sort name | take 1"),
        ["Notizen zum Kernel"]
    );
    bench.run("object.discard $alt");
    assert_eq!(bench.calls(), ["object.discard object=#6+#7"]);
    bench.run("titel = objects tram | get name");
    bench.run("object.create_note title:$titel");
    assert_eq!(bench.calls()[1], "object.create_note title=Tram 28");
    assert_eq!(bench.names("variables"), ["$alt", "$titel"]);
    assert_eq!(
        bench.failure("object.create_note title:$alt").1,
        "title:$alt"
    );
}

#[test]
fn objects_are_found_by_name_and_never_guessed() {
    let bench = Bench::new();
    bench.run("object.discard einkauf");
    assert_eq!(bench.calls(), ["object.discard object=#5"]);
    let (text, span) = bench.failure("object.discard Pack");
    assert_eq!(text, "Kein Objekt heißt „Pack“. Meinst du Packliste?");
    assert_eq!(span, "Pack");
    let (text, _) = bench.failure("object.discard Doppelt");
    assert!(text.starts_with("2 Objekte heißen „Doppelt“."), "{text}");
    bench.run(&format!("object.discard {}", "08".repeat(16)));
    assert_eq!(bench.calls()[1], "object.discard object=#8");
    assert_eq!(
        bench.failure("object.discard Nichts").0,
        "Kein passendes Objekt heißt „Nichts“."
    );
}

#[test]
fn a_missing_collection_is_made() {
    let bench = Bench::new();
    let output = bench.run("collection.add Einkauf,Packliste \"Neue Sammlung\"");
    let calls = bench.calls();
    assert_eq!(calls[0], "collection.create name=Neue Sammlung");
    assert_eq!(calls[1], "collection.add object=#5+#2 collection=#101");
    assert_eq!(output.undo, [1, 2]);
    // A preview would have to change something for that, so it says so.
    let (text, _) = bench.failure("preview collection.add Einkauf Andere");
    assert!(text.contains("gibt es noch nicht"), "{text}");
    assert_eq!(bench.calls().len(), 2);
}

#[test]
fn what_happened_before_a_failure_can_be_undone() {
    let bench = Bench::new();
    let reason = String::from("Dafür fehlt die Berechtigung.");
    bench
        .world
        .broken
        .replace(Some(("object.discard".into(), reason)));
    let (text, span) = bench.failure("objects tag:arbeit | object.tag tag:x | object.discard");
    assert_eq!(
        text,
        "1 Schritt ist ausgeführt, dann ging es nicht weiter: Dafür fehlt die Berechtigung."
    );
    assert_eq!(span, "object.discard");
    bench.run("undo");
    assert_eq!(*bench.world.undone.borrow(), [1]);
}

#[test]
fn an_undo_says_how_far_it_came() {
    let bench = Bench::new();
    bench.run("objects tag:arbeit | object.rename name:Alt");
    bench.world.kept.set(Some(1));
    let (text, _) = bench.failure("undo");
    assert_eq!(
        text,
        "1 Änderung ist zurückgenommen, die anderen nicht: Das wurde inzwischen geändert."
    );
    assert_eq!(*bench.world.undone.borrow(), [2]);
}

#[test]
fn mistakes_say_what_to_do() {
    let bench = Bench::new();
    for (line, text, span) in [
        (
            "objcts",
            "Den Befehl „objcts“ gibt es nicht. Meinst du „objects“?",
            "objcts",
        ),
        (
            "wasauchimmer",
            "Den Befehl „wasauchimmer“ gibt es nicht. „hilfe“ und „aktionen“ zeigen alle.",
            "wasauchimmer",
        ),
        (
            "sort name",
            "„sort“ braucht ein Ergebnis davor, zum Beispiel: objects | sort …",
            "sort",
        ),
        (
            "objects | sort farbe",
            "Die Spalte „farbe“ gibt es nicht. Vorhanden sind: name, kind, modified, size, versions, tags, created, branch, recovery, id",
            "farbe",
        ),
        (
            "objects | take viel",
            "„viel“ ist hier keine passende Zahl.",
            "viel",
        ),
        (
            "objects | take -1",
            "„-1“ ist hier keine passende Zahl.",
            "-1",
        ),
        (
            "objects | where size",
            "Eine Bedingung sieht so aus: where size > 1MB",
            "size",
        ),
        (
            "objects | where size > groß",
            "„groß“ passt nicht zu „Größe“.",
            "size > groß",
        ),
        (
            "objects farbe:rot",
            "Eine Angabe „farbe“ gibt es hier nicht. Möglich sind: text, kind, in, tag, recovery",
            "farbe:",
        ),
        (
            "objects tag:a tag:b",
            "„tag“ ist zweimal angegeben.",
            "tag:b",
        ),
        (
            "object.rename Einkauf",
            "Es fehlt: Name (name:…)",
            "object.rename",
        ),
        (
            "system.theme bunt",
            "„bunt“ ist nicht möglich. Zur Auswahl stehen: Hell, Dunkel",
            "bunt",
        ),
        ("status 5", "Mit „5“ kann der Befehl nichts anfangen.", "5"),
        ("read \"Tram 28\"", "„Tram 28“ enthält keinen Text.", "read"),
        (
            "objects doppelt | read",
            "„read“ zeigt genau ein Objekt, hier sind es 2. „take 1“ nimmt das erste.",
            "read",
        ),
        (
            "status | sort name",
            "„sort“ braucht eine Tabelle, etwa von „objects“.",
            "sort",
        ),
        ("objects | sum name", "„Name“ enthält keine Zahlen.", "name"),
        (
            "$weg | count",
            "Es gibt keine Variable $weg. „variables“ zeigt alle.",
            "$weg",
        ),
        (
            "objects \"offen",
            "Das schließende Anführungszeichen fehlt.",
            "\"offen",
        ),
    ] {
        let failure = bench.failure(line);
        assert_eq!(
            (failure.0.as_str(), failure.1.as_str()),
            (text, span),
            "{line}"
        );
    }
    bench.world.store_away.set(true);
    assert_eq!(
        bench.failure("objects").0,
        "Der Objektspeicher antwortet nicht."
    );
}

#[test]
fn words_of_people_choose_values() {
    let bench = Bench::new();
    for word in ["dark", "Dunkel", "dunkel"] {
        bench.run(&format!("system.theme {word}"));
    }
    bench.run("system.theme weiß");
    assert_eq!(
        bench.calls()[2..],
        ["system.theme theme=dark", "system.theme theme=light"]
    );
    // Several words without quotes are one text.
    assert_eq!(
        bench.names("objects ideen lissabon"),
        ["Ideen für Lissabon"]
    );
    bench.run("object.create_note Tisch in Belém bestellen");
    assert_eq!(
        bench.calls()[4],
        "object.create_note title=Tisch in Belém bestellen"
    );
}

#[test]
fn nothing_found_is_nothing_to_do() {
    let bench = Bench::new();
    let output = bench.run("objects gibtesnicht | object.erase");
    assert!(output.note.unwrap().starts_with("Kein Objekt gefunden"));
    assert!(bench.calls().is_empty());
    assert!(bench.run("objects gibtesnicht | read").note.is_some());
}

#[test]
fn the_mandate_is_narrowed_and_lifted() {
    let bench = Bench::new();
    bench.run("mandate observe in:Reise minutes:10");
    let limits = bench.world.limits.borrow().clone().unwrap();
    assert_eq!(limits.effect, Effect::Observe);
    assert_eq!(
        (limits.scope, limits.minutes),
        (Some(common::id(3)), Some(10))
    );
    assert_eq!(bench.session.limits(), Some(limits));
    bench.run("mandate all");
    assert_eq!(*bench.world.limits.borrow(), None);
}

#[test]
fn help_explains_commands_and_actions() {
    let bench = Bench::new();
    assert_eq!(bench.names("help").len(), 28);
    assert_eq!(bench.names("actions").len(), all_actions().len());
    for name in ["object.tag", "sortiere", "take"] {
        assert!(matches!(
            bench.run(&format!("help {name}")).data,
            Data::Help(_)
        ));
    }
    assert!(bench.run("clear").clear);
}

/// Labels of the suggestions at the end of a line.
fn suggested(bench: &Bench, line: &str) -> Vec<String> {
    let names = ["Reise".to_string(), "Zwei Wörter".to_string()];
    let completion = complete(line, &bench.session, &all_actions(), &names, DE);
    completion
        .suggestions
        .into_iter()
        .map(|s| s.label)
        .collect()
}

/// The line after the first suggestion was taken.
fn completed(bench: &Bench, line: &str) -> String {
    let names = ["Reise".to_string(), "Zwei Wörter".to_string()];
    let completion = complete(line, &bench.session, &all_actions(), &names, DE);
    let first = completion.suggestions.first().expect(line).clone();
    accept(line, &completion, &first)
}

#[test]
fn suggestions_fit_the_place() {
    let bench = Bench::new();
    bench.run("alt = objects");
    assert!(suggested(&bench, "").is_empty());
    assert_eq!(suggested(&bench, "obj")[0], "objekte");
    // Whoever writes the English name gets it.
    assert_eq!(suggested(&bench, "objects")[0], "objects");
    // The words of the user's language lead there, too.
    assert_eq!(suggested(&bench, "umben"), ["object.rename"]);
    assert_eq!(suggested(&bench, "sortiere"), Vec::<String>::new());
    assert_eq!(suggested(&bench, "objects | sor"), ["sortiere"]);
    assert_eq!(suggested(&bench, "objects | tak"), ["take"]);
    assert!(
        !suggested(&bench, "objects | s")
            .iter()
            .any(|name| name == "status" || name == "zustand")
    );
    assert_eq!(
        suggested(&bench, "objects kind:samm"),
        ["system/collection"]
    );
    assert_eq!(suggested(&bench, "objects | sort mod"), ["modified"]);
    assert_eq!(suggested(&bench, "objects | sort ge"), ["geändert"]);
    assert_eq!(suggested(&bench, "components | where mem"), ["memory"]);
    assert_eq!(suggested(&bench, "objects | where size ")[..2], ["=", "!="]);
    assert_eq!(
        suggested(&bench, "objects | sum ")[..2],
        ["größe", "versionen"]
    );
    assert_eq!(suggested(&bench, "$alt | sort ver")[0], "versionen");
    assert_eq!(
        suggested(&bench, "system.theme "),
        ["light", "dark", "erscheinungsbild:"]
    );
    assert_eq!(suggested(&bench, "object.discard zw"), ["Zwei Wörter"]);
    assert_eq!(suggested(&bench, "objects | object.tag "), ["schlagwort:"]);
    assert_eq!(suggested(&bench, "$a"), ["alt"]);
    assert_eq!(suggested(&bench, "help object.er"), ["object.erase"]);
}

#[test]
fn suggestions_are_taken_into_the_line() {
    let bench = Bench::new();
    for (line, after) in [
        ("obj", "objekte "),
        ("neu = obj", "neu = objekte "),
        ("preview object.er", "preview object.erase "),
        ("objects | tak", "objects | take "),
        ("objects ki", "objects kind:"),
        ("objects kind:", "objects kind:text/note "),
        ("object.discard zw", "object.discard \"Zwei Wörter\" "),
        ("object.discard \"zwei w", "object.discard \"Zwei Wörter\" "),
        (
            "collection.add object:Reise,zw",
            "collection.add object:\"Zwei Wörter\" ",
        ),
    ] {
        if line.contains(',') {
            // The list before the comma stays.
            assert_eq!(
                completed(&bench, line),
                "collection.add object:Reise,\"Zwei Wörter\" "
            );
        } else {
            assert_eq!(completed(&bench, line), after, "{line}");
        }
    }
}

/// Neither running nor completing ever panics, whatever is typed.
#[test]
fn any_line_is_survived() {
    let bench = Bench::new();
    let pieces = [
        "objects",
        " ",
        " | ",
        "sort",
        "kind:",
        "text/note",
        "$x",
        "x = ",
        "\"",
        ",",
        "where",
        "size",
        ">",
        "1MB",
        "take",
        "99999999999999999999",
        "-1",
        "object.tag",
        "Reise",
        "ä",
        "preview ",
        ":",
        "=",
        "select",
        "get",
        "name",
        "sum",
        "undo",
        "mandate",
        "minutes:",
        "1,5",
    ];
    let mut seed = 11u32;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) as usize % n
    };
    for _ in 0..4000 {
        let line: String = (0..random(9))
            .map(|_| pieces[random(pieces.len())])
            .collect();
        let _ = bench.try_run(&line);
        let completion = complete(&line, &bench.session, &all_actions(), &["Reise".into()], DE);
        for suggestion in &completion.suggestions {
            let _ = accept(&line, &completion, suggestion);
        }
    }
}

#[test]
fn the_network_is_a_table_of_typed_values() {
    let bench = Bench::new();
    assert_eq!(bench.names("netz"), ["time"]);
    assert_eq!(bench.names("network | where sent > 40"), ["time"]);
    assert_eq!(bench.names("netz | wo refused > 2"), Vec::<String>::new());
    let value = |line: &str| bench.run(line).data;
    assert_eq!(value("netz | get received"), Data::Value(Value::Int(48)));
    assert_eq!(
        value("netz | get hosts"),
        Data::Value(Value::Text("ptbtime1.ptb.de:123/udp".into()))
    );
    assert_eq!(value("verbindungen | count"), Data::Value(Value::Int(0)));
}
