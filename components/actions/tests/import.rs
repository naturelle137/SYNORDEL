//! `exchange.import` against a store in memory and a folder as the driver
//! shows it.

mod common;

use common::*;
use synordel_contracts::actions::ActionError;
use synordel_contracts::common::{ObjectId, Value};
use synordel_contracts::exchange::ExchangeError;
use synordel_contracts::exchange::exchange::Problem;
use synordel_contracts::import_mark;
use synordel_rt::exec::block_on;

const IMPORT: &str = "exchange.import";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";
const FILE_TIME: i64 = 1_600_000_000_000_000_000;

fn objects(value: &Value) -> Vec<ObjectId> {
    let Value::List(items) = value else {
        panic!("{value:?}")
    };
    items
        .iter()
        .map(|item| match item {
            Value::Object(id) => *id,
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn files_become_objects_that_one_undo_takes_back() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        // Larger than what a transaction takes.
        let large: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
        system.folder.put("Urlaub/Foto.png", PNG);
        system.folder.put("Grüße.txt", "Hallo\r\nWelt".as_bytes());
        system.folder.put("leer.bin", b"");
        system.folder.put("groß.bin", &large);

        let preview = user.preview(IMPORT, &[]).await.unwrap();
        assert_eq!(
            preview,
            "4 Dateien aus Synordel-Austausch importieren (300\u{a0}kB)."
        );
        assert!(
            system.store.all("image/png").await.is_empty(),
            "a preview changes nothing"
        );

        let done = run(&user, IMPORT, &[]).await;
        assert_eq!(
            done.summary,
            "4 Dateien aus Synordel-Austausch importiert (300\u{a0}kB)."
        );
        let ids = objects(&done.value);
        assert_eq!(ids.len(), 4);
        let mut found = Vec::new();
        for &id in &ids {
            let info = system.store.info(id).await.unwrap();
            assert!(!info.recovery);
            assert_eq!(
                (info.created, info.modified),
                (FILE_TIME, FILE_TIME),
                "{}",
                info.name
            );
            let source = &info.properties[0];
            assert_eq!(source.name, "Herkunft");
            let Value::Text(source) = &source.value else {
                panic!()
            };
            found.push((info.name, info.kind, info.size, source.clone()));
        }
        found.sort();
        let row = |name: &str, kind: &str, size: u64, path: &str| {
            (
                name.to_string(),
                kind.to_string(),
                size,
                format!("Synordel-Austausch/{path}"),
            )
        };
        assert_eq!(
            found,
            [
                row("Foto.png", "image/png", PNG.len() as u64, "Urlaub/Foto.png"),
                row("Grüße.txt", "text/note", 10, "Grüße.txt"),
                row("groß.bin", "application/octet-stream", 300_000, "groß.bin"),
                row("leer.bin", "application/octet-stream", 0, "leer.bin"),
            ]
        );

        user.undo(done.undo).await.unwrap();
        for &id in &ids {
            // Made by the transaction, or brought out of Recovery by it.
            assert!(system.store.info(id).await.is_none_or(|info| info.recovery));
        }
        // What was taken back can be imported again.
        let again = run(&user, IMPORT, &[]).await;
        assert_eq!(objects(&again.value).len(), 4);
    });
}

#[test]
fn the_same_content_is_not_imported_twice() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let own = system.store.add("text/note", "Liste", "Milch\n").await;
        system.folder.put("einkauf.txt", b"Milch\r\n");
        system.folder.put("a.bin", &[7; 100_000]);
        system.folder.put("b.bin", &[7; 100_000]);

        let done = run(&user, IMPORT, &[]).await;
        assert_eq!(
            done.summary,
            "„a.bin“ aus Synordel-Austausch importiert (100\u{a0}kB). 2 Dateien sind schon da."
        );
        let ids = objects(&done.value);
        assert!(ids.contains(&own), "the existing object is offered");

        let again = run(&user, IMPORT, &[]).await;
        assert_eq!(again.summary, "3 Dateien sind schon da.");
        assert_eq!(again.undo, 0);
        assert_eq!(objects(&again.value).len(), 2);
        assert_eq!(system.store.all("application/octet-stream").await.len(), 1);

        // Changed content is new content.
        system.folder.put("einkauf.txt", b"Brot\n");
        let third = run(&user, IMPORT, &[("files", text("einkauf.txt"))]).await;
        assert!(
            third.summary.starts_with("„einkauf.txt“ aus"),
            "{}",
            third.summary
        );
    });
}

#[test]
fn files_that_cannot_be_taken_do_not_stop_the_others() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        system.folder.put("gut.txt", b"gut");
        system.folder.put("zu.txt", b"x");
        system.folder.change("zu.txt", |file| {
            file.fails = Some(ExchangeError::Unreadable);
        });
        system.folder.put("weg.txt", b"y");
        system.folder.change("weg.txt", |file| {
            file.fails = Some(ExchangeError::Gone);
        });
        system.folder.put("b\u{fffd}se.txt", b"z");
        system.folder.change("b\u{fffd}se.txt", |file| {
            file.problem = Problem::Name;
        });
        system.folder.put("zeiger", b"");
        system
            .folder
            .change("zeiger", |file| file.problem = Problem::Link);
        system.folder.put("riesig.bin", &vec![0; (64 << 20) + 1]);

        let files = Value::List(
            [
                "gut.txt",
                "zu.txt",
                "weg.txt",
                "b\u{fffd}se.txt",
                "zeiger",
                "riesig.bin",
                "nie",
            ]
            .map(text)
            .to_vec(),
        );
        let done = run(&user, IMPORT, &[("files", files)]).await;
        assert_eq!(objects(&done.value).len(), 1);
        assert_eq!(
            done.summary,
            "„gut.txt“ aus Synordel-Austausch importiert (3\u{a0}B). \
             2 Dateien sind nicht mehr da. „zu.txt“ lässt sich nicht lesen. \
             „riesig.bin“ ist zu groß (mehr als 64\u{a0}MiB). \
             „b\u{fffd}se.txt“ hat einen unzulässigen Namen und bleibt draußen. \
             „zeiger“ ist eine Verknüpfung und wird nicht verfolgt."
        );

        // Nothing at all is a failure, with the reason.
        let (error, reason) = refused(&user, IMPORT, &[("files", text("nie"))]).await;
        assert_eq!(error, ActionError::Failed);
        assert_eq!(reason, "„nie“ ist nicht mehr da.");
    });
}

#[test]
fn marks_choose_files_like_their_paths() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        system.folder.put("a.txt", b"a");
        system.folder.put("b.txt", b"b");
        let marks = |paths: &[&str]| {
            let marks = paths.iter().flat_map(|path| import_mark(path));
            ("marks", Value::Bytes(marks.collect()))
        };

        // No mark means no file, not all of them.
        let done = run(&user, IMPORT, &[marks(&[])]).await;
        assert!(
            system.store.all("text/note").await.is_empty(),
            "{}",
            done.summary
        );

        let done = run(&user, IMPORT, &[marks(&["b.txt", "nie"])]).await;
        assert_eq!(objects(&done.value).len(), 1);
        assert_eq!(
            done.summary,
            "„b.txt“ aus Synordel-Austausch importiert (1\u{a0}B). \
             Eine ausgewählte Datei ist nicht mehr da."
        );

        let broken = ("marks", Value::Bytes(vec![0; 17]));
        let (error, _) = refused(&user, IMPORT, &[broken]).await;
        assert_eq!(error, ActionError::BadArguments);
    });
}

#[test]
fn pictures_texts_and_a_collection() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        system.folder.put("a.PNG", PNG);
        system.folder.put("b.jpg", b"jpeg");
        system.folder.put("c.md", b"# c");
        system.folder.put("d.pdf", b"%PDF");
        let trip = made(&run(&user, "collection.create", &[("name", text("Reise"))]).await);

        let kind = ("kind", text("pictures"));
        let preview = user
            .preview(IMPORT, &arguments(std::slice::from_ref(&kind)))
            .await
            .unwrap();
        assert!(preview.starts_with("2 Dateien aus"), "{preview}");
        let done = run(&user, IMPORT, &[kind, ("collection", Value::Object(trip))]).await;
        let mut members = system.store.members(trip).await;
        let mut made = objects(&done.value);
        members.sort();
        made.sort();
        assert_eq!(members, made);
        assert_eq!(system.store.all("image/jpeg").await.len(), 1);
        assert!(system.store.all("text/note").await.is_empty());

        let done = run(&user, IMPORT, &[("kind", text("texts"))]).await;
        assert!(done.summary.starts_with("„c.md“ aus"), "{}", done.summary);
        assert!(system.store.all("application/pdf").await.is_empty());
    });
}

#[test]
fn without_a_folder_one_sentence() {
    block_on(async {
        let system = Desk::without_folder().await;
        let user = system.user();
        let (_, reason) = refused(&user, IMPORT, &[]).await;
        assert_eq!(reason, "Es ist kein Austauschordner angeschlossen.");
        // Everything else works as before.
        run(&user, "object.create_note", &[]).await;
    });
}

#[test]
fn an_empty_folder_says_so() {
    block_on(async {
        let system = Desk::start().await;
        let done = run(&system.user(), IMPORT, &[]).await;
        assert_eq!(
            done.summary,
            "In Synordel-Austausch ist nichts, was sich dafür importieren lässt."
        );
    });
}
