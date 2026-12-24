//! Thousands of random operations against a simple model in memory. The
//! model holds every fact on its own, which also makes undo easy to state:
//! a transaction can be undone if all facts it changed are still as it left
//! them.

mod common;
use std::collections::{BTreeMap, BTreeSet};

use common::*;
use synordel_store::*;

const WORDS: [&str; 14] = [
    "alpha", "beta", "Gamma", "delta", "Straße", "Übung", "Öl", "käse", "report", "Bericht",
    "alphabet", "x1", "2026", "Zürich",
];
const KINDS: [&str; 4] = ["text/note", "text/plain", "image/png", "system/collection"];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fact {
    Name(ObjectId),
    Property(ObjectId, String),
    Recovery(ObjectId),
    Branch(ObjectId),
    Head(ObjectId, String),
    Relation(ObjectId, ObjectId, String),
}

#[derive(Clone, Debug, PartialEq)]
enum Is {
    Text(String),
    Value(Value),
    Flag(bool),
    Version(VersionId),
    Relation(Relation),
}

struct ModelVersion {
    parents: Vec<VersionId>,
    content: Vec<u8>,
    branch: String,
}

#[derive(Default)]
struct Model {
    facts: BTreeMap<Fact, Is>,
    kinds: BTreeMap<ObjectId, &'static str>,
    versions: BTreeMap<ObjectId, BTreeMap<VersionId, ModelVersion>>,
    /// Token → what changed: fact, before, after.
    undo: Vec<(u64, Vec<Change>)>,
    /// Transaction that created an object, and the versions it made.
    first: BTreeMap<ObjectId, (u64, BTreeSet<VersionId>)>,
}

type Change = (Fact, Option<Is>, Option<Is>);

impl Model {
    fn set(&mut self, log: &mut Vec<Change>, fact: Fact, is: Option<Is>) {
        let before = match &is {
            Some(is) => self.facts.insert(fact.clone(), is.clone()),
            None => self.facts.remove(&fact),
        };
        if before != is {
            log.push((fact, before, is));
        }
    }

    fn text(&self, fact: &Fact) -> &str {
        match self.facts.get(fact) {
            Some(Is::Text(t)) => t,
            other => panic!("{fact:?}: {other:?}"),
        }
    }

    fn head(&self, id: ObjectId) -> VersionId {
        let branch = self.text(&Fact::Branch(id)).to_string();
        match self.facts.get(&Fact::Head(id, branch)) {
            Some(Is::Version(v)) => *v,
            other => panic!("{other:?}"),
        }
    }

    /// Whether an object has the content that the transaction `token` has
    /// created it with.
    fn has_first_content(&self, id: ObjectId, token: u64) -> bool {
        let Some((made, first)) = self.first.get(&id) else {
            return false;
        };
        let versions = &self.versions[&id];
        let mut version = self.head(id);
        while !first.contains(&version) {
            version = versions[&version].parents[0];
        }
        *made == token && versions[&version].content == self.content(id)
    }

    /// Whether something is as it was. A version with the same content is as
    /// good.
    fn same(&self, fact: &Fact, was: &Option<Is>) -> bool {
        match (fact, self.facts.get(fact), was) {
            (Fact::Head(id, _), Some(Is::Version(now)), Some(Is::Version(was))) => {
                let versions = &self.versions[id];
                versions[now].content == versions[was].content
            }
            (_, now, was) => now == was.as_ref(),
        }
    }

    fn content(&self, id: ObjectId) -> &[u8] {
        &self.versions[&id][&self.head(id)].content
    }

    fn recovery(&self, id: ObjectId) -> bool {
        self.facts[&Fact::Recovery(id)] == Is::Flag(true)
    }

    fn properties(&self, id: ObjectId) -> BTreeMap<String, Value> {
        let from = Fact::Property(id, String::new());
        self.facts
            .range(from..)
            .map_while(|(fact, is)| match (fact, is) {
                (Fact::Property(o, name), Is::Value(v)) if *o == id => {
                    Some((name.clone(), v.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn relations(&self) -> impl Iterator<Item = &Relation> {
        self.facts.values().filter_map(|is| match is {
            Is::Relation(r) => Some(r),
            _ => None,
        })
    }

    fn history(&self, id: ObjectId) -> BTreeSet<VersionId> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![self.head(id)];
        while let Some(v) = todo.pop() {
            if seen.insert(v) {
                todo.extend(&self.versions[&id][&v].parents);
            }
        }
        seen
    }

    fn erase(&mut self, id: ObjectId) {
        let about = |fact: &Fact| match fact {
            Fact::Name(o)
            | Fact::Property(o, _)
            | Fact::Recovery(o)
            | Fact::Branch(o)
            | Fact::Head(o, _) => *o == id,
            Fact::Relation(a, b, _) => *a == id || *b == id,
        };
        self.facts.retain(|fact, _| !about(fact));
        self.undo
            .retain(|(_, log)| !log.iter().any(|c| about(&c.0)));
        self.kinds.remove(&id);
        self.versions.remove(&id);
    }

    /// Lower case, accents gone or spelled out.
    fn searchable(&self, id: ObjectId, all: bool) -> Vec<String> {
        let mut text = self.text(&Fact::Name(id)).to_string();
        if !all {
            return terms(&text);
        }
        for value in self.properties(id).values() {
            if let Value::Text(t) = value {
                text += &format!(" {t}");
            }
        }
        if self.kinds[&id].starts_with("text/") {
            text += " ";
            text += &String::from_utf8_lossy(self.content(id));
        }
        terms(&text)
    }

    fn finds(&self, id: ObjectId, word: &str) -> bool {
        let name = self.searchable(id, false);
        let all = self.searchable(id, true);
        [fold(word, false), fold(word, true)].iter().any(|w| {
            if w.chars().count() >= 3 {
                all.iter().any(|t| t.contains(w.as_str()))
            } else {
                all.contains(w) || name.iter().any(|t| t.starts_with(w.as_str()))
            }
        })
    }
}

fn terms(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .flat_map(|w| [fold(w, false), fold(w, true)])
        .collect()
}

fn fold(word: &str, spelled: bool) -> String {
    let word = word.to_lowercase().replace('ß', "ss");
    let e = if spelled { "e" } else { "" };
    word.replace('ä', &format!("a{e}"))
        .replace('ö', &format!("o{e}"))
        .replace('ü', &format!("u{e}"))
}

fn random_text(rng: &mut Rng, words: usize) -> String {
    let words: Vec<&str> = (0..words).map(|_| *rng.pick(&WORDS)).collect();
    words.join(" ")
}

/// Text only where it is indexed: random bytes contain more different words
/// than the index takes.
fn random_content(rng: &mut Rng, kind: &str) -> Vec<u8> {
    let choices = if kind.starts_with("text/") { 7 } else { 10 };
    match rng.below(choices) {
        0 => vec![],
        1..=6 => {
            let n = 1 + rng.below(40);
            random_text(rng, n).into_bytes()
        }
        // Few seeds: identical content appears again and again.
        7 | 8 => Rng::new(rng.below(5) as u64).bytes(20_000 + 1000 * rng.below(3)),
        _ => Rng::new(rng.below(3) as u64).bytes(700_000),
    }
}

fn random_value(rng: &mut Rng) -> Value {
    match rng.below(6) {
        0 => Value::Int(rng.next() as i64),
        1 => Value::Bool(rng.chance(50)),
        2 => Value::Bytes(rng.bytes(3000)),
        3 => Value::List(vec![Value::Int(1), Value::Time(2)]),
        _ => Value::Text(random_text(rng, 2)),
    }
}

type Disk = std::rc::Rc<MemDisk>;

async fn compare_object(store: &Store<Disk>, model: &Model, id: ObjectId) {
    let info = store.info(id).await.unwrap();
    assert_eq!(info.kind, model.kinds[&id]);
    assert_eq!(info.name, model.text(&Fact::Name(id)));
    assert_eq!(info.branch, model.text(&Fact::Branch(id)));
    assert_eq!(info.head, model.head(id));
    assert_eq!(info.recovery, model.recovery(id));
    assert_eq!(info.versions as usize, model.versions[&id].len());
    let properties: BTreeMap<String, Value> = info
        .properties
        .into_iter()
        .map(|p| (p.name, p.value))
        .collect();
    assert_eq!(properties, model.properties(id));
    let content = model.content(id);
    assert_eq!(info.size, content.len() as u64);
    assert!(store.read(id, None).await.unwrap() == content);
}

async fn compare_all(store: &Store<Disk>, model: &Model, rng: &mut Rng) {
    assert_eq!(store.stats().objects as usize, model.kinds.len());
    for id in model.kinds.keys().copied() {
        compare_object(store, model, id).await;
        for v in store.versions(id).await.unwrap() {
            let expected = &model.versions[&id][&v.id];
            assert_eq!(v.parents, expected.parents);
            assert_eq!(v.branch, expected.branch);
            assert!(store.read(id, Some(v.id)).await.unwrap() == expected.content);
        }
        let history = store.history(id, usize::MAX).await.unwrap();
        let history: BTreeSet<VersionId> = history.into_iter().map(|v| v.id).collect();
        assert_eq!(history, model.history(id));
        let mut relations = store.relations(id).await.unwrap();
        let mut expected: Vec<Relation> = model
            .relations()
            .filter(|r| r.source == id || r.target == id)
            .cloned()
            .collect();
        relations.sort_by_key(|r| (r.source, r.target, r.kind.clone()));
        expected.sort_by_key(|r| (r.source, r.target, r.kind.clone()));
        assert_eq!(relations, expected);
    }
    for _ in 0..12 {
        compare_query(store, model, rng).await;
    }
}

async fn compare_query(store: &Store<Disk>, model: &Model, rng: &mut Rng) {
    let ids: Vec<ObjectId> = model.kinds.keys().copied().collect();
    let mut query = Query::default();
    let mut words = vec![];
    for _ in 0..rng.below(3) {
        let word: Vec<char> = rng.pick(&WORDS).chars().collect();
        // Any part of three or more letters, or a beginning.
        let from = rng.below(word.len().saturating_sub(2));
        let to = if from == 0 {
            1 + rng.below(word.len())
        } else {
            from + 3
        };
        words.push(word[from..to].iter().collect::<String>());
    }
    query.text = words.join(" ");
    if rng.chance(30) {
        query.kinds.push(rng.pick(&KINDS).to_string());
    }
    if rng.chance(20) {
        query.kinds.push("text/*".into());
    }
    if rng.chance(30) && !ids.is_empty() {
        query.collection = Some(*rng.pick(&ids));
    }
    if rng.chance(20) && !ids.is_empty() {
        query.related_to = Some(*rng.pick(&ids));
    }
    query.recovery = *rng.pick(&[
        RecoveryFilter::Exclude,
        RecoveryFilter::Include,
        RecoveryFilter::Only,
    ]);
    let expected: BTreeSet<ObjectId> = ids
        .into_iter()
        .filter(|id| {
            let kind = model.kinds[id];
            let kind_ok = query.kinds.is_empty()
                || query
                    .kinds
                    .iter()
                    .any(|k| k == kind || k == "text/*" && kind.starts_with("text/"));
            let member = |c: &ObjectId| {
                let key = Fact::Relation(*c, *id, CONTAINS.into());
                model.facts.contains_key(&key)
            };
            let related = |o: &ObjectId| {
                model
                    .relations()
                    .any(|r| (r.source, r.target) == (*o, *id) || (r.target, r.source) == (*o, *id))
            };
            let recovery_ok = match query.recovery {
                RecoveryFilter::Exclude => !model.recovery(*id),
                RecoveryFilter::Include => true,
                RecoveryFilter::Only => model.recovery(*id),
            };
            kind_ok
                && recovery_ok
                && query.collection.as_ref().is_none_or(member)
                && query.related_to.as_ref().is_none_or(related)
                && words.iter().all(|w| model.finds(*id, w))
        })
        .collect();
    let found = store.query(&query).await.unwrap();
    assert_eq!(found.len(), expected.len(), "{query:?}");
    let found: BTreeSet<ObjectId> = found.into_iter().map(|o| o.id).collect();
    assert_eq!(found, expected, "{query:?}");
}

/// One random transaction of up to four changes, on both sides.
async fn transaction(store: &Store<Disk>, model: &mut Model, rng: &mut Rng) {
    let mut log = vec![];
    let mut tx = store.begin(cause("step"));
    let mut touched: Vec<ObjectId> = vec![];
    let mut committed: BTreeSet<ObjectId> = BTreeSet::new();
    let mut created: Vec<ObjectId> = vec![];
    // New versions get their identity at the commit.
    let mut pending: Vec<(ObjectId, Vec<VersionId>, Vec<u8>)> = vec![];
    for _ in 0..1 + rng.below(4) {
        let known: Vec<ObjectId> = model
            .kinds
            .keys()
            .filter(|id| !created.contains(id))
            .copied()
            .collect();
        if known.is_empty() || rng.chance(if known.len() < 40 { 25 } else { 5 }) {
            let kind = *rng.pick(&KINDS);
            let name = random_text(rng, 2);
            let content = random_content(rng, kind);
            let value = random_value(rng);
            let property = Property {
                name: "p1".into(),
                value: value.clone(),
            };
            let id = tx
                .create(kind, &name, content.clone(), vec![property])
                .await
                .unwrap();
            model.kinds.insert(id, kind);
            model.facts.insert(Fact::Name(id), Is::Text(name));
            model
                .facts
                .insert(Fact::Property(id, "p1".into()), Is::Value(value));
            model
                .facts
                .insert(Fact::Branch(id), Is::Text("main".into()));
            model.set(&mut log, Fact::Recovery(id), Some(Is::Flag(false)));
            pending.push((id, vec![], content));
            created.push(id);
            continue;
        }
        let id = *rng.pick(&known);
        touched.push(id);
        match rng.below(9) {
            0 | 1 if !committed.contains(&id) => {
                let content = random_content(rng, model.kinds[&id]);
                let head = model.head(id);
                let mut parents = vec![head];
                let other = *rng.pick(&model.versions[&id].keys().copied().collect::<Vec<_>>());
                if rng.chance(20) && other != head {
                    parents.push(other);
                }
                tx.merge(id, head, parents[1..].to_vec(), content.clone())
                    .await
                    .unwrap();
                pending.push((id, parents, content));
                committed.insert(id);
            }
            2 if !committed.contains(&id) => {
                let versions: Vec<VersionId> = model.versions[&id].keys().copied().collect();
                let from = *rng.pick(&versions);
                tx.restore(id, from).unwrap();
                let content = model.versions[&id][&from].content.clone();
                pending.push((id, vec![model.head(id)], content));
                committed.insert(id);
            }
            3 => {
                let name = random_text(rng, 2);
                tx.rename(id, &name).unwrap();
                model.set(&mut log, Fact::Name(id), Some(Is::Text(name)));
            }
            4 => {
                let name = format!("p{}", rng.below(4));
                let value = if rng.chance(30) {
                    Value::None
                } else {
                    random_value(rng)
                };
                let property = Property {
                    name: name.clone(),
                    value: value.clone(),
                };
                tx.set_property(id, property).unwrap();
                let is = (value != Value::None).then_some(Is::Value(value));
                model.set(&mut log, Fact::Property(id, name), is);
            }
            5 => {
                let target = *rng.pick(&known);
                let kind = *rng.pick(&[CONTAINS, "about"]);
                let fact = Fact::Relation(id, target, kind.into());
                if model.facts.contains_key(&fact) && rng.chance(50) {
                    tx.unrelate(id, target, kind).unwrap();
                    model.set(&mut log, fact, None);
                } else if target != id {
                    let relation = Relation {
                        source: id,
                        target,
                        kind: kind.into(),
                        origin: Origin::Agent,
                        confidence: rng.below(101) as u8,
                        time: 1 + rng.below(1000) as i64,
                    };
                    tx.relate(relation.clone()).unwrap();
                    model.set(&mut log, fact, Some(Is::Relation(relation)));
                }
            }
            6 => {
                let on = rng.chance(50);
                tx.set_recovery(id, on).unwrap();
                model.set(&mut log, Fact::Recovery(id), Some(Is::Flag(on)));
            }
            7 if !committed.contains(&id) => {
                let name = format!("branch{}", rng.below(3));
                let head = Fact::Head(id, name.clone());
                if model.facts.contains_key(&head) {
                    tx.switch_branch(id, &name).unwrap();
                } else {
                    let versions: Vec<VersionId> = model.versions[&id].keys().copied().collect();
                    let at = *rng.pick(&versions);
                    tx.branch(id, &name, at).unwrap();
                    model.set(&mut log, head, Some(Is::Version(at)));
                }
                model.set(&mut log, Fact::Branch(id), Some(Is::Text(name)));
                // The base of a later commit in the same transaction would
                // be the new head; keep the cases apart.
                committed.insert(id);
            }
            _ => {}
        }
    }
    let done = tx.commit().await.unwrap();
    for (id, parents, content) in pending {
        let info = store.info(id).await.unwrap();
        let versions = model.versions.entry(id).or_default();
        versions.insert(
            info.head,
            ModelVersion {
                parents,
                content,
                branch: info.branch.clone(),
            },
        );
        let fact = Fact::Head(id, info.branch);
        if created.contains(&id) {
            model.facts.insert(fact, Is::Version(info.head));
        } else {
            model.set(&mut log, fact, Some(Is::Version(info.head)));
        }
    }
    for id in touched.iter().chain(&created) {
        compare_object(store, model, *id).await;
    }
    for id in created {
        let versions = model.versions[&id].keys().copied().collect();
        model.first.insert(id, (done.undo, versions));
    }
    if done.undo != 0 {
        model.undo.push((done.undo, log));
        if model.undo.len() > 1000 {
            model.undo.remove(0);
        }
    }
}

/// The object whose record a fact belongs to.
fn object_of(fact: &Fact) -> Option<ObjectId> {
    match fact {
        Fact::Name(o)
        | Fact::Property(o, _)
        | Fact::Recovery(o)
        | Fact::Branch(o)
        | Fact::Head(o, _) => Some(*o),
        Fact::Relation(..) => None,
    }
}

async fn undo(store: &Store<Disk>, model: &mut Model, rng: &mut Rng) -> bool {
    if model.undo.is_empty() {
        return false;
    }
    let recent = model.undo.len().min(6);
    let at = model.undo.len() - 1 - rng.below(recent);
    let (token, log) = &model.undo[at];
    let token = *token;
    // Per fact: the state before the first and after the last change.
    let mut facts: BTreeMap<&Fact, (&Option<Is>, &Option<Is>)> = BTreeMap::new();
    for (fact, before, after) in log {
        facts
            .entry(fact)
            .and_modify(|(_, last)| *last = after)
            .or_insert((before, after));
    }
    let created = |id: &ObjectId| {
        facts
            .get(&Fact::Recovery(*id))
            .is_some_and(|f| f.0.is_none())
    };
    let mut possible = facts.iter().all(|(fact, (before, after))| match fact {
        // Covered by the test for later changes below.
        Fact::Recovery(id) if created(id) => model.has_first_content(*id, token),
        // A branch is removed only as it was made.
        Fact::Head(..) if before.is_none() => model.facts.get(fact) == after.as_ref(),
        _ => model.same(fact, after),
    });
    // A branch that was added is removed again, so it must not be in use.
    for (fact, (before, _)) in &facts {
        if let (Fact::Head(id, name), None) = (fact, before) {
            let current = model.text(&Fact::Branch(*id)) == name;
            possible &= !current || facts.contains_key(&Fact::Branch(*id));
        }
    }
    let result = store.undo(token, cause("undo")).await;
    if !possible {
        assert_eq!(result.unwrap_err(), Error::Conflict, "{facts:?}");
        return false;
    }
    let done = result.unwrap_or_else(|e| panic!("{e}: {facts:?}"));
    let changes: Vec<(Fact, Option<Is>)> = facts
        .iter()
        .map(|(fact, (before, _))| match fact {
            Fact::Recovery(id) if created(id) => ((*fact).clone(), Some(Is::Flag(true))),
            _ => ((*fact).clone(), (*before).clone()),
        })
        .collect();
    model.undo.remove(at);
    let mut redo = vec![];
    for (fact, before) in changes {
        let before = match (&fact, before) {
            // The branch had been removed and comes back as it was.
            (Fact::Head(..), before) if !model.facts.contains_key(&fact) => before,
            (Fact::Head(id, branch), Some(Is::Version(old))) => {
                // Undone by a new version with the old content.
                let branches = store.branches(*id).await.unwrap();
                let (_, now) = branches.iter().find(|(name, _)| name == branch).unwrap();
                let was = model.facts.get(&fact).cloned();
                let Some(Is::Version(was)) = was else {
                    panic!()
                };
                let versions = model.versions.get_mut(id).unwrap();
                let version = ModelVersion {
                    parents: vec![was],
                    content: versions[&old].content.clone(),
                    branch: branch.clone(),
                };
                versions.insert(*now, version);
                Some(Is::Version(*now))
            }
            (_, before) => before,
        };
        model.set(&mut redo, fact, before);
    }
    let ids: BTreeSet<ObjectId> = redo.iter().filter_map(|c| object_of(&c.0)).collect();
    for id in ids {
        compare_object(store, model, id).await;
    }
    if done.undo != 0 {
        model.undo.push((done.undo, redo));
    }
    true
}

fn simulate(seed: u64, steps: usize) {
    run(async {
        let mut rng = Rng::new(seed);
        let mut store = fresh(1 << 16).await;
        let mut model = Model::default();
        let mut snapshots: Vec<(u64, String)> = vec![];
        let mut undone = 0;
        for n in 1..=steps {
            match rng.below(100) {
                0..=69 => transaction(&store, &mut model, &mut rng).await,
                70..=81 => undone += undo(&store, &mut model, &mut rng).await as usize,
                82..=86 => {
                    let gone: Vec<ObjectId> = model
                        .kinds
                        .keys()
                        .copied()
                        .filter(|id| model.recovery(*id))
                        .collect();
                    if !gone.is_empty() {
                        let id = *rng.pick(&gone);
                        store.erase(id).await.unwrap();
                        collect_all(&store).await;
                        model.erase(id);
                    }
                }
                87..=91 => {
                    store.gc_step(1 + rng.below(100)).await.unwrap();
                }
                92 | 93 => {
                    store.compact_step(1 + rng.below(20)).await.unwrap();
                }
                94 if snapshots.len() < 4 => {
                    let state = dump(&store.view()).await.unwrap();
                    let taken = store.snapshot(&format!("s{n}")).await.unwrap();
                    snapshots.push((taken.value, state));
                }
                95 | 96 if !snapshots.is_empty() => {
                    let i = rng.below(snapshots.len());
                    let (generation, state) = &snapshots[i];
                    let view = store.at(*generation).await.unwrap();
                    assert!(dump(&view).await.unwrap() == *state);
                    drop(view);
                    store.delete_snapshot(*generation).await.unwrap();
                    snapshots.remove(i);
                }
                _ => {
                    let disk = store.io().clone();
                    drop(store);
                    store = mount(disk, seed * 1000 + n as u64).await.unwrap();
                }
            }
            if n % 100 == 0 {
                assert_consistent(&store, &format!("seed {seed}, step {n}")).await;
            }
            if n % 250 == 0 || n == steps {
                compare_all(&store, &model, &mut rng).await;
            }
        }
        let verification = store.verify().await.unwrap();
        assert_eq!(verification.damaged_chunks + verification.damaged_pages, 0);
        assert_eq!(verification.chunks, store.stats().chunks);
        println!(
            "seed {seed}: {steps} steps, {undone} undone, {:?}",
            store.stats()
        );
        assert!(undone > steps / 50);
        // Take everything away again: no block may stay behind.
        for (generation, _) in snapshots {
            store.delete_snapshot(generation).await.unwrap();
        }
        for id in model.kinds.keys() {
            store.set_recovery(*id, true, cause("")).await.unwrap();
            store.erase(*id).await.unwrap();
        }
        collect_all(&store).await;
        assert_consistent(&store, "emptied").await;
        let empty = store.stats();
        assert_eq!((empty.objects, empty.versions, empty.chunks), (0, 0, 0));
        let baseline = fresh(1 << 16).await.stats().used;
        assert!(empty.used < baseline + 200 * BLOCK_SIZE as u64, "{empty:?}");
    });
}

#[test]
fn random_operations_1() {
    simulate(1, 3000);
}

#[test]
fn random_operations_2() {
    simulate(2, 3000);
}

#[test]
fn random_operations_3() {
    simulate(3, 3000);
}
