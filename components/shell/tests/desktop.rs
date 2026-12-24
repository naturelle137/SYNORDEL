//! What a user does with the desktop, from the first start on. Pictures land
//! in `build/shell`.

mod common;

use std::time::Duration;

use common::{Setup, World};
use synordel_appkit::query_all;
use synordel_contracts::common::{Origin, Property, Value};
use synordel_contracts::compositor::ShellControl;
use synordel_contracts::storage::Query;
use synordel_contracts::storage::object_store::Access;
use synordel_rt::exec::{block_on, join, yield_now};
use synordel_rt::time::sleep;
use synordel_teststore::TestStore;

/// First tile of the first context, and the one below.
const TILE: (i32, i32) = (180, 96);
const SECOND: (i32, i32) = (180, 176);

#[test]
fn the_first_start() {
    block_on(async {
        let setup = Setup {
            greeted: false,
            ..Setup::default()
        };
        let world = World::with(setup).await;
        world.shot("greeting").await;
        world.key("esc").await;
        world.shot("first").await;
        assert_eq!(
            world.contexts().await,
            ["Erste Schritte", "Balkon bepflanzen"]
        );
        // Nobody is greeted twice.
        let world = world.reboot().await;
        world.shot("second-start").await;
        assert_eq!(world.contexts().await.len(), 2);
    });
}

#[test]
fn objects_open_and_move() {
    block_on(async {
        let world = World::new().await;
        world.move_to(TILE.0, TILE.1).await;
        world.open(TILE.0, TILE.1).await;
        world.shot("opened").await;
        let welcome = world.object("text/note", "Willkommen bei Synordel").await;
        assert_eq!(world.windows().await[0].object, welcome);
        // It is shown again instead of a second time.
        world.key("ctrl+alt+down").await;
        world.settle().await;
        world.double_click(TILE.0, TILE.1).await;
        world
            .until("the window again", async || {
                let windows = world.windows().await;
                windows.len() == 1 && windows[0].focused
            })
            .await;
        world.key("alt+f4").await;
        world
            .until("no window", async || world.windows().await.is_empty())
            .await;

        // Dragged to another place, and back with Ctrl+Z.
        world.drag(SECOND, (SECOND.0 + 400, SECOND.1 + 200)).await;
        world.shot("moved").await;
        world.key("ctrl+z").await;
        world.shot("moved-back").await;
    });
}

/// The plane lies below the windows, its menu above them.
#[test]
fn the_menu_of_a_tile_beside_a_window() {
    block_on(async {
        let world = World::new().await;
        world.open(TILE.0, TILE.1).await;
        let window = world.windows().await[0].frame;
        world.drag((window.x + 200, window.y + 18), (400, 74)).await;
        world.settle().await;
        world.right_click(SECOND.0, SECOND.1).await;
        world.shot("menu-above-window").await;
        world.key("down").await;
        world.key("down").await;
        world.key("enter").await;
        world.shot("rename-above-window").await;
        world.write("Umbenannt").await;
        world.key("enter").await;
        world
            .until("the new name", async || {
                world.object("image/png", "Umbenannt").await.is_some()
            })
            .await;
    });
}

#[test]
fn relations_of_a_selected_object() {
    block_on(async {
        let world = World::new().await;
        world.key("ctrl+alt+2").await;
        world.settle().await;
        world.click(560, 136).await;
        world.shot("relations").await;
        world.right_click(560, 136).await;
        world.shot("object-menu").await;
        world.key("down").await;
        world.key("down").await;
        world.key("down").await;
        world.key("right").await;
        world.shot("object-menu-more").await;
        world.key("esc").await;
        world.key("esc").await;
        world.settle().await;
        world.right_click(700, 600).await;
        world.shot("plane-menu").await;
    });
}

#[test]
fn a_goal_from_the_first_letter_to_undo() {
    block_on(async {
        let world = World::new().await;
        world.key("ctrl+space").await;
        world.shot("goal-empty").await;
        world.write("erstelle eine notiz Einkauf").await;
        world.shot("goal-typing").await;
        world.key("enter").await;
        world
            .until("the note", async || {
                world.object("text/note", "Einkauf").await.is_some()
            })
            .await;
        // Its tile is on the plane, and the way back in the report, which stays
        // while the pointer is there.
        world.move_to(836, 762).await;
        world.shot("goal-done").await;
        world.click(836, 762).await;
        world
            .until("no note", async || {
                world.object("text/note", "Einkauf").await.is_none()
            })
            .await;
        world.shot("goal-undone").await;
    });
}

#[test]
fn a_plan_is_shown_before_it_runs() {
    block_on(async {
        let world = World::new().await;
        world.key("ctrl+space").await;
        world
            .write("erstelle eine notiz Rom und lege sie in die sammlung Reisen")
            .await;
        world.key("enter").await;
        world.shot("plan").await;
        assert!(world.object("text/note", "Rom").await.is_none());
        world.key("enter").await;
        world
            .until("the collection", async || {
                world.object("system/collection", "Reisen").await.is_some()
            })
            .await;
        world.shot("plan-done").await;

        // What cannot be undone needs more than Enter.
        world.key("ctrl+space").await;
        world.write("fahre den rechner herunter").await;
        world.key("enter").await;
        world.shot("plan-final").await;
        world.key("enter").await;
        world.settle().await;
        assert!(world.manager.calls.borrow().is_empty());
        world.key("ctrl+enter").await;
        world
            .until("the end", async || {
                world
                    .manager
                    .calls
                    .borrow()
                    .contains(&"shutdown false".into())
            })
            .await;
    });
}

#[test]
fn questions_and_lists() {
    block_on(async {
        let world = World::new().await;
        world.key("ctrl+space").await;
        world.write("17 * 23").await;
        world.key("enter").await;
        world.shot("answer-value").await;
        world.key("esc").await;
        world.key("esc").await;
        world.settle().await;
        world.key("ctrl+space").await;
        world.write("zeige alle notizen").await;
        world.key("enter").await;
        world.shot("answer-list").await;
        world.key("down").await;
        world.key("enter").await;
        world
            .until("a window", async || world.windows().await.len() == 1)
            .await;
        world.key("ctrl+space").await;
        world.write("xyzzy blubb").await;
        world.key("enter").await;
        world.shot("not-understood").await;
        // What was asked before comes back with the arrow keys.
        world.key("esc").await;
        world.key("esc").await;
        world.settle().await;
        world.key("ctrl+space").await;
        world.key("up").await;
        world.shot("goal-history").await;
    });
}

/// What a goal opens is still there when the goal is done.
#[test]
fn contexts_and_the_overview_in_words() {
    block_on(async {
        let world = World::new().await;
        world.key("ctrl+space").await;
        world.write("zeig die übersicht").await;
        world.key("enter").await;
        world.shot("goal-overview").await;
        // Enter shows the first context with nothing open in it.
        world.key("esc").await;
        world.settle().await;
        world.key("ctrl+space").await;
        world.write("wechsel zum kontext balkon").await;
        world.shot("goal-context").await;
        world.key("enter").await;
        world.shot("goal-context-done").await;
        world.key("ctrl+space").await;
        world.write("schließe den kontext erste schritte").await;
        world.key("enter").await;
        world
            .until("one context", async || world.contexts().await.len() == 1)
            .await;
        assert_eq!(world.contexts().await, ["Balkon bepflanzen"]);
    });
}

#[test]
fn the_window_in_front_in_words() {
    block_on(async {
        let world = World::new().await;
        world.open(TILE.0, TILE.1).await;
        world.key("ctrl+space").await;
        world.write("mach das fenster groß").await;
        world.key("enter").await;
        world
            .until("the whole plane", async || {
                world.windows().await[0].maximized
            })
            .await;
        world.settle().await;
        world.key("ctrl+space").await;
        world.write("schließ das fenster").await;
        world.shot("goal-window").await;
        world.key("enter").await;
        world
            .until("no window", async || world.windows().await.is_empty())
            .await;
        // Without one the reason is said.
        world.key("ctrl+space").await;
        world.write("fenster minimieren").await;
        world.key("enter").await;
        world.shot("goal-no-window").await;
    });
}

#[test]
fn contexts_come_and_go() {
    block_on(async {
        let world = World::new().await;
        // The sign behind the tabs
        world.click(327, 18).await;
        world.shot("context-new").await;
        world.write("Garten").await;
        world.key("enter").await;
        world
            .until("the context", async || world.contexts().await.len() == 3)
            .await;
        world.shot("context-empty").await;
        // Views belong to a context.
        world.click(28, 240).await;
        world
            .until("the console", async || world.windows().await.len() == 1)
            .await;
        world.settle().await;
        world.key("ctrl+alt+1").await;
        world.shot("context-other").await;
        assert!(!world.windows().await[0].focused);
        world.key("ctrl+alt+3").await;
        world.settle().await;
        assert!(world.windows().await[0].focused);
        world.right_click(352, 18).await;
        world.shot("context-menu").await;
        world.key("up").await;
        world.key("enter").await;
        world
            .until("two contexts", async || world.contexts().await.len() == 2)
            .await;
        world.shot("context-closed").await;
        assert!(world.windows().await.is_empty());
        // Undo brings it back with its view.
        world.key("ctrl+z").await;
        world
            .until("the context with its view", async || {
                world.contexts().await.len() == 3 && world.windows().await.len() == 1
            })
            .await;
        world.shot("context-back").await;
        // Another order
        world.drag((112, 18), (240, 18)).await;
        world.settle().await;
        sleep(Duration::from_millis(400)).await;
        assert_eq!(
            world.contexts().await,
            ["Balkon bepflanzen", "Erste Schritte", "Garten"]
        );
        world.shot("context-order").await;
    });
}

/// The user goes on while the shell still waits for a list of windows from
/// before.
#[test]
fn a_late_list_of_windows_does_not_lead_back() {
    block_on(async {
        let world = World::new().await;
        world.open(TILE.0, TILE.1).await;
        world.settle().await;
        let id = world.windows().await[0].id;
        let lists = world.way.lists.get();
        world.way.hold(true);
        let desktop = world.compositor.connect::<ShellControl>().unwrap();
        desktop.maximize(id, true).await.unwrap();
        world
            .until("a list", async || world.way.lists.get() > lists)
            .await;
        // The second tab. There is no window that could get the keyboard.
        world.click(240, 18).await;
        world
            .until("the other context", async || {
                !world.windows().await[0].focused
            })
            .await;
        world.way.hold(false);
        world
            .until("the context is stored", async || {
                world.last_context().await == "Balkon bepflanzen"
            })
            .await;
        world.settle().await;
        sleep(Duration::from_millis(400)).await;
        assert_eq!(world.last_context().await, "Balkon bepflanzen");
        assert!(!world.windows().await[0].focused);
        // The tab of the first one still leads there.
        world.click(112, 18).await;
        world
            .until("the window again", async || {
                world.windows().await[0].focused
            })
            .await;
    });
}

#[test]
fn keys_of_the_desktop_survive_a_list_that_fails() {
    block_on(async {
        let world = World::new().await;
        world.open(TILE.0, TILE.1).await;
        world.settle().await;
        let id = world.windows().await[0].id;
        let lists = world.way.lists.get();
        world.way.refuse.set(true);
        let desktop = world.compositor.connect::<ShellControl>().unwrap();
        desktop.maximize(id, true).await.unwrap();
        world
            .until("a list", async || world.way.lists.get() > lists)
            .await;
        world.settle().await;
        world.way.refuse.set(false);
        world.key("ctrl+alt+2").await;
        world
            .until("the other context", async || {
                !world.windows().await[0].focused
            })
            .await;
    });
}

/// Together the members need more than one message of the store.
#[test]
fn many_and_large_members_keep_their_places() {
    block_on(async {
        let store = TestStore::new().await;
        let mut lines = String::from("1");
        let mut members = Vec::new();
        for index in 0..8 {
            let name = format!("Notiz {index}");
            let object = store.add("text/note", &name, "Text").await;
            let draft = Property {
                name: "draft".into(),
                value: Value::Text("x".repeat(18_000)),
            };
            let access = Access {
                write: true,
                ..Access::default()
            };
            let opened = store.client().open(object, access, "note").await.unwrap();
            let opened = opened.into_client();
            opened.set_property(&draft).await.unwrap();
            let id = synordel_appkit::values::object_id(&object);
            lines += &format!(
                "\n{id} {} {}",
                8 + 200 * (index % 4),
                408 + 80 * (index / 4)
            );
            members.push(object);
        }
        let tiles = |value: &str| Property {
            name: "tiles".into(),
            value: Value::Bytes(value.as_bytes().to_vec()),
        };
        let (client, origin) = (store.client(), Origin::User);
        let properties = [tiles(&lines)];
        let created = client.create("system/context", "Viel", &[], &properties, origin, "test");
        let context = created.await.unwrap().id;
        for member in &members {
            store.contain(context, *member).await;
        }
        let setup = Setup {
            greeted: false,
            ..Setup::default()
        };
        let world = World::on(store, setup).await;
        world.shot("many-members").await;
        // A new object makes the shell write the places of all.
        let new = world.store.add("text/note", "Neu", "").await;
        world.store.contain(context, new).await;
        let stored = async || {
            let info = world.store.info(context).await.unwrap();
            let tiles = info.properties.into_iter().find(|p| p.name == "tiles");
            match tiles.unwrap().value {
                Value::Bytes(bytes) => String::from_utf8(bytes).unwrap(),
                other => panic!("{other:?}"),
            }
        };
        let id = synordel_appkit::values::object_id(&new);
        world
            .until("a place for the new one", async || {
                stored().await.contains(&id)
            })
            .await;
        assert!(stored().await.starts_with(&lines), "{}", stored().await);
    });
}

/// While a long list is read the last object changes and becomes the first.
#[test]
fn a_change_meanwhile_hides_no_member() {
    block_on(async {
        let store = TestStore::new().await;
        let mut last = Vec::new();
        for index in 0..60 {
            last.push(store.add("text/note", &format!("{index}"), "").await);
        }
        let query = Query {
            kinds: vec!["text/note".into()],
            ..Query::default()
        };
        let access = Access {
            write: true,
            ..Access::default()
        };
        let changed = Property {
            name: "draft".into(),
            value: Value::Int(1),
        };
        for (pause, object) in last.into_iter().enumerate().take(40) {
            let (client, other) = (store.client(), store.client());
            let opened = other.open(object, access, "note").await.unwrap();
            let opened = opened.into_client();
            let change = async {
                // At every moment of the reading once.
                for _ in 0..pause {
                    yield_now().await;
                }
                opened.set_property(&changed).await.unwrap();
            };
            let (found, ()) = join(query_all(&client, &query), change).await;
            let mut ids: Vec<_> = found.unwrap().iter().map(|info| info.id).collect();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), 60, "after {pause}");
        }
    });
}

/// More objects than places are kept for.
#[test]
fn a_very_full_context_comes_to_rest() {
    block_on(async {
        let store = TestStore::new().await;
        let context = store.add("system/context", "Voll", "").await;
        for index in 0..410 {
            let object = store.add("text/note", &format!("Notiz {index}"), "").await;
            store.contain(context, object).await;
        }
        let setup = Setup {
            greeted: false,
            ..Setup::default()
        };
        let world = World::on(store, setup).await;
        world.settle().await;
        sleep(Duration::from_millis(500)).await;
        let before = world.store.generation();
        sleep(Duration::from_millis(1000)).await;
        assert_eq!(world.store.generation(), before);
    });
}

#[test]
fn things_beside_the_bars() {
    block_on(async {
        let world = World::new().await;
        world.click(1210, 18).await;
        world.shot("calendar").await;
        world.key("esc").await;
        world.click(1115, 18).await;
        world.shot("keymap").await;
        world.key("esc").await;
        world.click(28, 772).await;
        world.shot("power").await;
        world.key("down").await;
        world.key("down").await;
        world.key("enter").await;
        world.shot("end").await;
        world.key("esc").await;
        world.settle().await;
        assert!(world.manager.calls.borrow().is_empty());
        world.move_to(28, 152).await;
        sleep(Duration::from_millis(450)).await;
        world.shot("label").await;
        world.move_to(28, 196).await;
        world.shot("label-next").await;
        world.right_click(28, 240).await;
        world.shot("application-menu").await;
        world.key("esc").await;
        world.key("ctrl+space").await;
        world.write("erstelle eine notiz Einkauf").await;
        world.key("enter").await;
        world.settle().await;
        world.click(1082, 18).await;
        world.shot("activity").await;
    });
}

#[test]
fn the_overview() {
    block_on(async {
        let world = World::new().await;
        world.click(28, 240).await;
        world
            .until("the console", async || world.windows().await.len() == 1)
            .await;
        world.key("ctrl+alt+2").await;
        world.settle().await;
        world.open(560, 136).await;
        world.settle().await;
        world.key("super").await;
        world.shot("overview").await;
        world.key("up").await;
        world.settle().await;
        world.key("enter").await;
        world.shot("overview-chosen").await;
        let windows = world.windows().await;
        assert!(
            windows
                .iter()
                .any(|w| w.component == "console" && w.focused)
        );
        // Held, and let go
        world.hold("ctrl+tab", Duration::from_millis(600)).await;
        world.settle().await;
    });
}

#[test]
fn everything_is_back_after_a_restart() {
    block_on(async {
        let world = World::new().await;
        world.open(TILE.0, TILE.1).await;
        world.settle().await;
        let frame = world.windows().await[0].frame;
        let title = (frame.x + 200, frame.y + 15);
        world.drag(title, (title.0 + 120, title.1 + 60)).await;
        world.key("ctrl+alt+2").await;
        world.click(28, 240).await;
        world
            .until("the console", async || world.windows().await.len() == 2)
            .await;
        world.settle().await;
        let before = world.windows().await;
        world.shot("before-restart").await;
        // Longer than the pause before views are written
        sleep(Duration::from_millis(2200)).await;
        let world = world.reboot().await;
        world
            .until("both windows", async || world.windows().await.len() == 2)
            .await;
        world.shot("after-restart").await;
        let after = world.windows().await;
        for window in &before {
            let same = after.iter().find(|w| w.component == window.component);
            let same = same.unwrap();
            assert_eq!((same.frame, same.context), (window.frame, window.context));
            assert_eq!(same.object, window.object);
        }
        let console = after.iter().find(|w| w.component == "console").unwrap();
        assert!(console.focused);
    });
}

#[test]
fn news_and_problems() {
    block_on(async {
        let world = World::new().await;
        world.manager.change("xhci", |info| info.restarts += 1);
        world.shot("restarted").await;
        world.click(28, 240).await;
        world
            .until("the console", async || world.windows().await.len() == 1)
            .await;
        world.manager.crash("console");
        world
            .until("no window", async || world.windows().await.is_empty())
            .await;
        world.shot("crashed").await;
        // Somebody else asks for the user's word.
        let console = world.actions_of("console");
        let refused = console.invoke("system.restart", &[]).await;
        assert!(refused.is_err());
        world.shot("consent").await;
        world.key("enter").await;
        world.shot("consent-refused").await;
        // Esc refuses as well: nothing waits any more.
        assert!(console.invoke("system.restart", &[]).await.is_err());
        world.settle().await;
        world.key("esc").await;
        world
            .until("no request", async || world.requests().await == 0)
            .await;
        assert!(console.invoke("system.restart", &[]).await.is_err());
        world.settle().await;
        world.key("right").await;
        world.key("tab").await;
        world.key("enter").await;
        world.settle().await;
        console.invoke("system.restart", &[]).await.unwrap();
        assert_eq!(
            world.manager.calls.borrow().last().unwrap(),
            "shutdown true"
        );
    });
}

#[test]
fn light_english_and_large() {
    block_on(async {
        let world = World::new().await;
        world.open(TILE.0, TILE.1).await;
        let settings = world.settings_client();
        let text = |text: &str| Value::Text(text.into());
        settings
            .set("appearance.theme", &text("light"))
            .await
            .unwrap();
        world.shot("light").await;
        settings
            .set("general.locale", &text("en-US"))
            .await
            .unwrap();
        world.settle().await;
        world.key("ctrl+space").await;
        world.write("note").await;
        world.shot("light-english").await;
        world.key("esc").await;
        settings
            .set("appearance.scale", &Value::Int(150))
            .await
            .unwrap();
        world.settle().await;
        world.key("ctrl+space").await;
        world.shot("light-150").await;
        world.key("esc").await;
        settings
            .set("appearance.theme", &text("dark"))
            .await
            .unwrap();
        world.settle().await;
        world.key("super").await;
        world.shot("dark-150-overview").await;
    });
}

#[test]
fn a_large_screen() {
    block_on(async {
        let setup = Setup {
            width: 2560,
            height: 1440,
            ..Setup::default()
        };
        let world = World::with(setup).await;
        world.key("ctrl+space").await;
        world.write("notiz").await;
        world.shot("2560").await;
    });
}

#[test]
fn the_desktop_by_keyboard_only() {
    block_on(async {
        let world = World::new().await;
        // The plane, the bar, the rail
        world.key("right").await;
        world.key("down").await;
        world.key("menu").await;
        world.shot("keyboard-menu").await;
        world.key("esc").await;
        world.settle().await;
        world.key("f2").await;
        world.shot("keyboard-rename").await;
        world.write("Mein Name").await;
        world.key("enter").await;
        world
            .until("another name", async || {
                world.object("text/note", "Mein Name").await.is_some()
                    || world.object("image/png", "Mein Name").await.is_some()
            })
            .await;
        world.key("ctrl+alt+tab").await;
        world.key("tab").await;
        world.shot("keyboard-bar").await;
    });
}
