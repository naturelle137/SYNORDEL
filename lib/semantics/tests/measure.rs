//! The measurement behind the choice of the model (`docs/dependencies.md`):
//! today's word search of the store and the search by meaning on the same
//! notes and queries.
//!
//! ```text
//! SYNORDEL_MODELS=<dir> cargo test --release -p synordel-semantics \
//!     --test measure -- --ignored --nocapture
//! ```
//!
//! The threshold is chosen on the `dev` set alone and then applied to the
//! frozen `test` set. `SYNORDEL_DUMP=<dir>` writes the pieces of the notes for
//! `tools/semantics/alternatives.py`.

use std::collections::BTreeMap;
use std::future::Future;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use synordel_semantics::{Index, Model, pieces, similarity};
use synordel_store::{
    Cause, Environment, FormatOptions, MemDisk, ObjectId, Options, Origin, Query, Store,
};

const FIRST: usize = 5;

struct Note {
    id: String,
    lang: String,
    title: String,
    body: String,
}

impl Note {
    fn text(&self) -> String {
        format!("{}\n{}", self.title, self.body)
    }
}

struct Wanted {
    lang: String,
    query: String,
    id: String,
}

struct Set {
    notes: Vec<Note>,
    queries: Vec<Wanted>,
    absent: Vec<(String, String)>,
}

fn rows(set: &str, part: &str) -> Vec<Vec<String>> {
    let path = format!("{}/tests/data/{set}-{part}.tsv", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .map(|line| {
            line.split('\t')
                .map(|f| f.replace("\\n", "\n"))
                .collect()
        })
        .collect()
}

fn read(set: &str) -> Set {
    let notes = rows(set, "notes")
        .into_iter()
        .map(|r| {
            let [id, lang, title, body] = <[String; 4]>::try_from(r).expect("four fields");
            Note {
                id,
                lang,
                title,
                body,
            }
        })
        .collect();
    let queries = rows(set, "queries")
        .into_iter()
        .map(|r| {
            let [lang, query, id] = <[String; 3]>::try_from(r).expect("three fields");
            Wanted { lang, query, id }
        })
        .collect();
    let absent = rows(set, "absent")
        .into_iter()
        .map(|r| {
            let [lang, query] = <[String; 2]>::try_from(r).expect("two fields");
            (lang, query)
        })
        .collect();
    Set {
        notes,
        queries,
        absent,
    }
}

/// What one way of searching answers: the closest notes with their scores,
/// best first.
type Ranking<'a> = dyn Fn(&str) -> Vec<(usize, f32)> + 'a;

/// Share of the queries whose note is among the first five hits at or above
/// the threshold.
fn found(set: &Set, search: &Ranking, threshold: f32, lang: Option<&str>) -> (usize, usize) {
    let queries = set
        .queries
        .iter()
        .filter(|q| lang.is_none_or(|l| q.lang == l));
    let (mut hit, mut all) = (0, 0);
    for wanted in queries {
        all += 1;
        hit += usize::from(
            search(&wanted.query)
                .iter()
                .take(FIRST)
                .any(|(n, score)| *score >= threshold && set.notes[*n].id == wanted.id),
        );
    }
    (hit, all)
}

/// Share of the queries without an answer for which nothing is shown.
fn nothing(set: &Set, search: &Ranking, threshold: f32) -> (usize, usize) {
    let quiet = set
        .absent
        .iter()
        .filter(|(_, query)| search(query).iter().all(|(_, s)| *s < threshold))
        .count();
    (quiet, set.absent.len())
}

fn percent((part, all): (usize, usize)) -> String {
    format!("{:5.1} % ({part}/{all})", 100.0 * part as f32 / all as f32)
}

/// The smallest threshold with which nothing is shown for 90 % of the queries
/// without an answer.
fn threshold(set: &Set, search: &Ranking) -> f32 {
    let mut highest: Vec<f32> = set
        .absent
        .iter()
        .map(|(_, q)| search(q).first().map_or(-1.0, |(_, s)| *s))
        .collect();
    highest.sort_by(f32::total_cmp);
    let index = (highest.len() * 9).div_ceil(10) - 1;
    highest[index] + 0.0005
}

fn report(name: &str, dev: (&Set, &Ranking), test: (&Set, &Ranking)) {
    let at = threshold(dev.0, dev.1);
    println!("\n## {name}, threshold {at:.3} (chosen on dev)");
    for (label, (set, search)) in [("dev ", dev), ("test", test)] {
        println!(
            "{label} first five, no threshold: {}",
            percent(found(set, search, -1.0, None))
        );
        println!(
            "{label} first five, threshold:    {}  de {}  en {}",
            percent(found(set, search, at, None)),
            percent(found(set, search, at, Some("de"))),
            percent(found(set, search, at, Some("en"))),
        );
        println!(
            "{label} nothing recognised:       {}",
            percent(nothing(set, search, at))
        );
    }
    println!("trade-off on test (threshold: found / nothing):");
    for step in 1..=12 {
        let at = step as f32 * 0.05;
        println!(
            "  {at:.2}: {} / {}",
            percent(found(test.0, test.1, at, None)),
            percent(nothing(test.0, test.1, at))
        );
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

struct Env(std::cell::Cell<u64>);

impl Environment for Env {
    fn now(&self) -> i64 {
        self.0.set(self.0.get() + 1);
        self.0.get() as i64
    }
    fn random(&self, out: &mut [u8]) {
        self.0.set(self.0.get() + 1);
        let bytes = self.0.get().to_le_bytes();
        for (o, b) in out.iter_mut().zip(bytes.iter().cycle()) {
            *o = *b;
        }
    }
}

/// The word search as the object space asks it.
fn words(set: &Set) -> impl Fn(&str) -> Vec<(usize, f32)> {
    let disk = MemDisk::new(100_000);
    let env = || Env(std::cell::Cell::new(1));
    block_on(Store::format(&disk, &env(), FormatOptions::default())).unwrap();
    let store = block_on(Store::mount(disk, Box::new(env()), Options::default())).unwrap();
    let mut ids: BTreeMap<ObjectId, usize> = BTreeMap::new();
    for (n, note) in set.notes.iter().enumerate() {
        let cause = Cause::new(Origin::User, "measure", "");
        let done = block_on(store.create(
            "text/plain",
            &note.title,
            note.body.as_bytes().to_vec(),
            Vec::new(),
            cause,
        ))
        .unwrap();
        ids.insert(done.value.id, n);
    }
    move |text: &str| {
        let query = Query {
            text: text.into(),
            limit: FIRST as u32,
            ..Query::default()
        };
        block_on(store.query(&query))
            .unwrap()
            .into_iter()
            .map(|hit| (ids[&hit.id], 1.0))
            .collect()
    }
}

/// The library: the closest piece of each note.
fn by_pieces<'a>(model: &'a Model<'a>, set: &Set) -> impl Fn(&str) -> Vec<(usize, f32)> + 'a {
    let mut index = Index::new(model);
    for (n, note) in set.notes.iter().enumerate() {
        index.insert(model, n, &note.text());
    }
    move |text: &str| {
        model
            .embed(text)
            .map(|query| index.search(&query, -1.0, FIRST))
            .unwrap_or_default()
            .into_iter()
            .map(|hit| (hit.key, hit.score))
            .collect()
    }
}

/// One vector for the whole note, as the model card uses the model.
fn by_note<'a>(model: &'a Model<'a>, set: &Set) -> impl Fn(&str) -> Vec<(usize, f32)> + 'a {
    let vectors: Vec<_> = set.notes.iter().map(|n| model.embed(&n.text())).collect();
    move |text: &str| {
        let Some(query) = model.embed(text) else {
            return Vec::new();
        };
        let mut hits: Vec<(usize, f32)> = vectors
            .iter()
            .enumerate()
            .filter_map(|(n, v)| v.as_ref().map(|v| (n, similarity(&query, v))))
            .collect();
        hits.sort_by(|a, b| b.1.total_cmp(&a.1));
        hits.truncate(FIRST);
        hits
    }
}

fn dump(directory: &str, name: &str, set: &Set) {
    let mut out = String::new();
    for note in &set.notes {
        let text = note.text();
        let parts: Vec<String> = pieces(&text)
            .into_iter()
            .map(|r| serde_json::to_string(&text[r]).unwrap())
            .collect();
        out.push_str(&format!("[{}]\n", parts.join(",")));
    }
    std::fs::write(format!("{directory}/{name}-pieces.jsonl"), out).unwrap();
}

#[test]
#[ignore = "needs the model files"]
fn measure() {
    let dev = read("dev");
    let test = read("test");
    for (name, set) in [("dev", &dev), ("test", &test)] {
        println!(
            "{name}: {} notes, {} queries, {} without answer, {} German notes",
            set.notes.len(),
            set.queries.len(),
            set.absent.len(),
            set.notes.iter().filter(|n| n.lang == "de").count(),
        );
    }
    if let Ok(directory) = std::env::var("SYNORDEL_DUMP") {
        dump(&directory, "dev", &dev);
        dump(&directory, "test", &test);
    }

    let (word_dev, word_test) = (words(&dev), words(&test));
    println!("\n## Word search of the store (today)");
    for (name, set, search) in [("dev ", &dev, &word_dev), ("test", &test, &word_test)] {
        println!(
            "{name} first five: {}  nothing recognised: {}",
            percent(found(set, search, 0.0, None)),
            percent(nothing(set, search, 0.5))
        );
    }

    let directory = std::env::var("SYNORDEL_MODELS").expect("SYNORDEL_MODELS");
    for file in ["meaning.synsem", "meaning-all.synsem"] {
        let start = Instant::now();
        let Ok(bytes) = std::fs::read(std::path::Path::new(&directory).join(file)) else {
            println!("\n{file}: not there");
            continue;
        };
        let read = start.elapsed();
        let start = Instant::now();
        let model = Model::load(&bytes).unwrap();
        println!(
            "\n# {file}: {} bytes, {} tokens, read {read:?}, checked {:?}",
            bytes.len(),
            model.count(),
            start.elapsed()
        );
        let start = Instant::now();
        let pieces_dev = by_pieces(&model, &dev);
        let pieces_test = by_pieces(&model, &test);
        println!(
            "indexed {} notes in {:?}",
            dev.notes.len() + test.notes.len(),
            start.elapsed()
        );
        report("closest piece", (&dev, &pieces_dev), (&test, &pieces_test));
        let (note_dev, note_test) = (by_note(&model, &dev), by_note(&model, &test));
        report("whole note", (&dev, &note_dev), (&test, &note_test));
    }
}
