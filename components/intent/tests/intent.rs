//! From a sentence to changed objects and back, through the real action
//! service.

#[path = "../../actions/tests/common/mod.rs"]
mod common;

use std::time::Duration;

use common::{Desk, log, text};
use synordel_contracts::actions::{Actions, Effect};
use synordel_contracts::common::{ObjectId, Origin, Value};
use synordel_contracts::intent::Intent;
use synordel_contracts::intent::intent::{Client, IntentError, Plan, Result as Outcome};
use synordel_contracts::settings::Settings;
use synordel_rt::exec::block_on;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time;

struct Whole {
    desk: Desk,
    service: Component,
    client: Client,
}

impl Whole {
    async fn start() -> Whole {
        let desk = Desk::start().await;
        let service = Builder::new()
            .connection("storage", desk.store.provider())
            .service::<Settings>("settings", &desk.settings)
            .service::<Actions>("actions", &desk.actions)
            .spawn("intent", synordel_intent::run);
        service.ready().await;
        let client = service.connect::<Intent>().unwrap();
        Whole {
            desk,
            service,
            client,
        }
    }

    async fn plan(&self, goal: &str, focus: Option<ObjectId>) -> Plan {
        match self.client.interpret(goal, focus).await {
            Ok(plans) => plans.into_iter().next().unwrap(),
            Err(error) => {
                let advice = self.client.advise(goal, focus).await.unwrap();
                panic!("{goal}: {error}: {}", advice.reason)
            }
        }
    }

    async fn run(&self, goal: &str) -> Outcome {
        let plan = self.plan(goal, None).await;
        self.client.execute(plan.id).await.unwrap()
    }

    async fn named(&self, kind: &str, name: &str) -> Option<ObjectId> {
        let all = self.desk.store.all(kind).await;
        let found = all
            .iter()
            .find(|object| object.name == name && !object.recovery);
        found.map(|object| object.id)
    }
}

#[test]
fn a_goal_with_two_steps() {
    block_on(async {
        let system = Whole::start().await;
        let goal = "Erstelle eine Notiz Einkauf und lege sie in die Sammlung Zuhause";
        let plan = system.plan(goal, None).await;
        assert_eq!(plan.interpreter, "rules");
        assert_eq!(plan.max_effect, Effect::Reversible);
        assert_eq!(
            plan.understanding,
            "Notiz „Einkauf“ erstellen, Sammlung „Zuhause“ erstellen und „Einkauf“ zu „Zuhause“ hinzufügen"
        );
        // Proposing changes nothing.
        assert!(system.desk.store.all("text/note").await.is_empty());

        let result = system.client.execute(plan.id).await.unwrap();
        assert_eq!((result.completed, &result.failed), (3, &None));
        assert_eq!(
            result.summary,
            "Notiz „Einkauf“ erstellt. Sammlung „Zuhause“ erstellt. „Einkauf“ zu „Zuhause“ hinzugefügt."
        );
        let note = system.named("text/note", "Einkauf").await.unwrap();
        let home = system.named("system/collection", "Zuhause").await.unwrap();
        assert_eq!(system.desk.store.members(home).await, [note]);
        let version = &system.desk.store.history(note).await[0];
        assert_eq!(
            (version.origin, version.author.as_str()),
            (Origin::User, "intent")
        );
        // A plan is carried out once.
        let again = system.client.execute(plan.id).await.unwrap_err();
        assert_eq!(again.service(), Some(IntentError::Expired));

        // One undo for everything.
        let undone = system.client.undo(result.undo).await.unwrap();
        assert!(undone.starts_with("Rückgängig gemacht:"), "{undone}");
        assert!(system.named("text/note", "Einkauf").await.is_none());
        assert!(system.named("system/collection", "Zuhause").await.is_none());
        assert!(system.client.undo(result.undo).await.is_err());
    });
}

#[test]
fn the_index_follows_the_store() {
    block_on(async {
        let system = Whole::start().await;
        // Known at once, whoever made it.
        let id = system
            .desk
            .store
            .add("text/note", "Tragflächen", "Auftrieb und Profil")
            .await;
        let plan = system.plan("Öffne Tragflaechn", None).await;
        assert_eq!(plan.steps[0].arguments[0].value, Value::Object(id));
        assert!(plan.confidence < 100);
        system.run("Benenne Tragflächen in Flügel um").await;
        assert_eq!(system.desk.store.info(id).await.unwrap().name, "Flügel");
        assert!(
            system
                .client
                .interpret("Öffne Tragflächen", None)
                .await
                .is_err()
        );
        // Contents are searched by the store.
        system
            .run("Verschiebe alles über Auftrieb nach Archiv")
            .await;
        let archive = system.named("system/collection", "Archiv").await.unwrap();
        assert_eq!(system.desk.store.members(archive).await, [id]);
        system.run("Lösche alle Notizen aus Archiv").await;
        assert!(system.desk.store.info(id).await.unwrap().recovery);
        system.run("Stelle Flügel wieder her").await;
        assert!(!system.desk.store.info(id).await.unwrap().recovery);

        // Also over a restart of the store, at any moment of it.
        let mut other = id;
        for (round, wait) in [50, 0, 1, 2, 4, 8, 12, 20].into_iter().enumerate() {
            system.desk.store.restart();
            time::sleep(Duration::from_millis(wait)).await;
            let name = format!("Rumpf {}", ["A", "B", "C", "D", "E", "F", "G", "H"][round]);
            other = system.desk.store.add("text/note", &name, "").await;
            if wait == 0 {
                // The service has not heard of the end yet: nobody can know.
                time::sleep(Duration::from_millis(5)).await;
            }
            let plan = system.plan(&format!("Öffne „{name}“"), None).await;
            assert_eq!(plan.steps[0].arguments[0].value, Value::Object(other));
        }
        assert_ne!(other, id);
        // And `this` is what the user looks at.
        let plan = system.plan("Dupliziere das", Some(id)).await;
        assert_eq!(plan.steps[0].arguments[0].value, Value::Object(id));
        let error = system
            .client
            .interpret("Dupliziere das", None)
            .await
            .unwrap_err();
        assert_eq!(error.service(), Some(IntentError::Ambiguous));
    });
}

#[test]
fn a_failed_step_takes_the_others_back() {
    block_on(async {
        let system = Whole::start().await;
        let sound = system.desk.store.add("audio/wav", "Wind", "").await;
        // Nothing opens a sound.
        let result = system.run("Benenne Wind in Sturm um und öffne ihn").await;
        assert_eq!(result.completed, 0);
        assert_eq!(
            result.failed.as_deref(),
            Some("Keine Anwendung öffnet „Sturm“. Es wurde nichts geändert.")
        );
        assert_eq!(result.undo, 0);
        assert_eq!(system.desk.store.info(sound).await.unwrap().name, "Wind");

        // The object goes away between plan and execution.
        let id = system.desk.store.add("text/note", "Kurz", "").await;
        let plan = system
            .plan("Erstelle eine Notiz Neu und benenne Kurz in Lang um", None)
            .await;
        let store = system.desk.store.client();
        store.set_recovery(id, true).await.unwrap();
        store.erase(id).await.unwrap();
        let result = system.client.execute(plan.id).await.unwrap();
        assert!(
            result
                .failed
                .unwrap()
                .starts_with("Das Objekt gibt es nicht mehr.")
        );
        assert!(system.named("text/note", "Neu").await.is_none());
    });
}

#[test]
fn irreversible_plans_need_the_users_word() {
    block_on(async {
        let system = Whole::start().await;
        let consent = system.desk.consent();
        let id = system.desk.store.add("text/note", "Geheim", "").await;
        let goal = "Erstelle eine Notiz Rest und lösche Geheim endgültig";
        let plan = system.plan(goal, None).await;
        assert_eq!(plan.max_effect, Effect::Irreversible);
        let error = system.client.execute(plan.id).await.unwrap_err();
        assert_eq!(error.service(), Some(IntentError::Denied));
        // Made up consent is none.
        let result = system
            .client
            .execute_with_consent(plan.id, &[42])
            .await
            .unwrap();
        assert!(result.failed.is_some());
        assert!(system.desk.store.info(id).await.is_some());
        assert!(system.named("text/note", "Rest").await.is_none());

        let plan = system.plan(goal, None).await;
        let step = &plan.steps[1];
        let token = consent.grant(&step.action, &step.arguments).await.unwrap();
        let result = system
            .client
            .execute_with_consent(plan.id, &[token])
            .await
            .unwrap();
        assert_eq!((result.completed, result.failed), (2, None));
        assert!(system.desk.store.info(id).await.is_none());
        // What can be taken back still can.
        system.client.undo(result.undo).await.unwrap();
        assert!(system.named("text/note", "Rest").await.is_none());
    });
}

#[test]
fn questions_are_answered() {
    block_on(async {
        let system = Whole::start().await;
        let result = system.run("Was ist 15 % von 240?").await;
        assert_eq!((result.value, result.undo), (text("36"), 0));
        let id = system.desk.store.add("text/note", "Rom", "Kolosseum").await;
        let result = system.run("Suche nach Kolosseum").await;
        assert_eq!(result.value, Value::List(vec![Value::Object(id)]));
        assert!(
            system
                .run("Wie spät ist es?")
                .await
                .summary
                .ends_with("Uhr")
        );
        let suggestions = system.client.suggest("ro", None).await.unwrap();
        assert!(
            suggestions.iter().any(|s| s.title == "Rom"),
            "{suggestions:?}"
        );

        let error = system
            .client
            .interpret("Wie wird das Wetter?", None)
            .await
            .unwrap_err();
        assert_eq!(error.service(), Some(IntentError::NotUnderstood));
        let advice = system
            .client
            .advise("Wie wird das Wetter?", None)
            .await
            .unwrap();
        assert!(!advice.reason.is_empty() && !advice.suggestions.is_empty());

        // The language of the answer is a matter of the connection, then of
        // the settings.
        system.client.set_locale("en-GB").unwrap();
        let plan = system.plan("Benenne Rom in Paris um", None).await;
        assert_eq!(plan.understanding, "Rename “Rom” to “Paris”");
        let result = system.client.execute(plan.id).await.unwrap();
        assert_eq!(result.summary, "Renamed “Rom” to “Paris”.");
        let german = system.service.connect::<Intent>().unwrap();
        let plans = german.interpret("rename Paris to Rom", None).await.unwrap();
        assert_eq!(plans[0].understanding, "„Paris“ in „Rom“ umbenennen");
    });
}

#[test]
fn plans_belong_to_their_client_and_are_recorded() {
    block_on(async {
        let system = Whole::start().await;
        system.desk.store.add("text/note", "A1", "").await;
        let plan = system.plan("Lösche A1", None).await;
        let other = system.service.connect::<Intent>().unwrap();
        let error = other.execute(plan.id).await.unwrap_err();
        assert_eq!(error.service(), Some(IntentError::Expired));
        system.client.execute(plan.id).await.unwrap();
        system
            .run("Erstelle eine Notiz B1 und erstelle eine Notiz B2")
            .await;
        let user = system.desk.user();
        let entries = log(&user).await;
        assert_eq!(entries.len(), 3);
        assert!(
            entries
                .iter()
                .all(|e| e.holder == "intent" && e.origin == Origin::User && e.undo != 0)
        );
        // Undo without words takes back the whole last plan, then the one
        // before.
        common::run(&user, "system.undo", &[]).await;
        assert!(system.named("text/note", "B1").await.is_none());
        assert!(system.named("text/note", "B2").await.is_none());
        assert!(system.named("text/note", "A1").await.is_none());
        let result = system.run("Rückgängig").await;
        assert_eq!(result.failed, None);
        assert!(system.named("text/note", "A1").await.is_some());
    });
}

#[test]
fn survives_a_restart_of_the_action_service() {
    block_on(async {
        let system = Whole::start().await;
        system.desk.actions.kill();
        let plan = system.plan("Erstelle eine Notiz X", None).await;
        let error = system.client.execute(plan.id).await;
        assert!(error.is_err() || error.unwrap().failed.is_some());
    });
}

#[test]
fn an_import_names_number_and_size_before_it_runs() {
    block_on(async {
        let system = Whole::start().await;
        system.desk.folder.put("a.png", b"\x89PNG\r\n\x1a\n");
        system.desk.folder.put("b.png", b"\x89PNG\r\n\x1a\nb");
        system.desk.folder.put("c.txt", b"c");
        for goal in ["importiere alle Bilder", "import all pictures"] {
            let plan = system.plan(goal, None).await;
            assert_eq!(
                plan.understanding,
                "2 Dateien aus Synordel-Austausch importieren (17\u{a0}B)."
            );
            assert_eq!(plan.steps[0].description, plan.understanding);
            // Below what the desktop runs without showing it.
            assert!(plan.confidence < 90);
        }
        let done = system.run("importiere alle Bilder").await;
        assert_eq!(done.failed, None);
        assert_eq!(system.desk.store.all("image/png").await.len(), 2);
        system.client.undo(done.undo).await.unwrap();
        let left = system.desk.store.all("image/png").await;
        assert!(left.iter().all(|object| object.recovery));
    });
}

#[test]
fn an_export_that_overwrites_is_shown_and_needs_the_users_word() {
    block_on(async {
        let system = Whole::start().await;
        system.desk.store.add("text/note", "Liste", "meine").await;
        let goal = "Exportiere Liste";

        // Nothing is there: an ordinary plan.
        let plan = system.plan(goal, None).await;
        assert_eq!(plan.max_effect, Effect::Reversible);

        system.desk.folder.put("Liste.md", b"theirs");
        let plan = system.plan(goal, None).await;
        assert_eq!(plan.max_effect, Effect::Irreversible);
        assert!(plan.confidence <= 89);
        assert!(
            plan.understanding.contains("„Liste.md“"),
            "{}",
            plan.understanding
        );
        let error = system.client.execute(plan.id).await.unwrap_err();
        assert_eq!(error.service(), Some(IntentError::Denied));
        assert_eq!(system.desk.folder.text("Liste.md"), "theirs");

        let plan = system.plan(goal, None).await;
        let step = &plan.steps[0];
        let consent = system.desk.consent();
        let token = consent.grant(&step.action, &step.arguments).await.unwrap();
        let result = system
            .client
            .execute_with_consent(plan.id, &[token])
            .await
            .unwrap();
        assert_eq!(result.failed, None);
        assert_eq!(system.desk.folder.text("Liste.md"), "meine");
    });
}
