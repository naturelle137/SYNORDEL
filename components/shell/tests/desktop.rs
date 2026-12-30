//! What a user does with the desktop, from the first start on. Pictures land
//! in `build/shell`.

mod common;

use std::time::Duration;

use common::{Setup, World, picture};
use synordel_appkit::query_all;
use synordel_contracts::common::{ObjectId, Origin, Property, Value};
use synordel_contracts::compositor::ShellControl;
use synordel_contracts::storage::Query;
use synordel_contracts::storage::object_store::Access;
use synordel_objects_ui::difference::Change;
use synordel_objects_ui::draft::Draft;
use synordel_rt::exec::{block_on, join, yield_now};
use synordel_rt::time::sleep;
use synordel_teststore::TestStore;

/// Names of the first two tiles of the first context.
const TILE: (i32, i32) = (180, 96);
const SECOND: (i32, i32) = (500, 96);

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
        world.drag((window.x + 200, window.y + 18), (920, 74)).await;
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
        world.open(600, 216).await;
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
                    || world
                        .object("system/collection", "Mein Name")
                        .await
                        .is_some()
            })
            .await;
        world.key("ctrl+alt+tab").await;
        world.key("tab").await;
        world.shot("keyboard-bar").await;
    });
}

/// What the store keeps of the places and sizes in a context.
async fn places(world: &World, context: &str) -> Vec<String> {
    let id = world.object("system/context", context).await.unwrap();
    let info = world.store.info(id).await.unwrap();
    let tiles = info.properties.into_iter().find(|p| p.name == "tiles");
    let Some(Value::Bytes(bytes)) = tiles.map(|p| p.value) else {
        return Vec::new();
    };
    let text = String::from_utf8(bytes).unwrap();
    text.lines().skip(1).map(String::from).collect()
}

/// Place and size of the tile of an object, without its identity.
async fn place(world: &World, context: &str, object: ObjectId) -> String {
    let id = synordel_appkit::values::object_id(&object);
    let lines = places(world, context).await;
    let line = lines.iter().find_map(|line| line.strip_prefix(&id));
    line.map(|line| line.trim().to_string()).unwrap_or_default()
}

/// Dragged at a corner, by keyboard and from the menu; taken back like a
/// movement, and there after the next start.
#[test]
fn a_tile_is_resized_and_stays_so() {
    block_on(async {
        let world = World::new().await;
        let context = "Erste Schritte";
        let note = world.object("text/note", "Willkommen bei Synordel").await;
        let note = note.unwrap();
        let is = async |world: &World, wanted: &str| {
            world
                .until(wanted, async || place(world, context, note).await == wanted)
                .await;
        };
        is(&world, "32 32 296 296").await;
        // Its corner lies at 383, 363 of the screen.
        world.drag((TILE.0, TILE.1), (TILE.0 + 400, TILE.1)).await;
        is(&world, "432 32 296 296").await;
        world.drag((782, 362), (782 + 160, 362 + 200)).await;
        is(&world, "432 32 456 496").await;
        world.shot("resized").await;
        world.key("ctrl+z").await;
        is(&world, "432 32 296 296").await;
        // By keyboard, in steps of the grid.
        world.key("ctrl+shift+down").await;
        is(&world, "432 32 296 304").await;
        world.key("ctrl+shift+left").await;
        world.key("ctrl+shift+right").await;
        is(&world, "432 32 296 304").await;
        world.key("ctrl+z").await;
        is(&world, "432 32 288 304").await;
        // From the menu.
        world.right_click(600, 96).await;
        world.shot("size-menu").await;
        for key in ["down", "down", "down", "down", "right"] {
            world.key(key).await;
        }
        world.shot("size-submenu").await;
        for key in ["down", "down", "down", "enter"] {
            world.key(key).await;
        }
        is(&world, "432 32 480 360").await;
        // At the left edge it grows to the left.
        world.drag((489, 200), (489 - 80, 200)).await;
        is(&world, "352 32 560 360").await;

        let world = world.reboot().await;
        is(&world, "352 32 560 360").await;
        world.shot("resized-after-start").await;
    });
}

/// A context with large tiles of everything, and of what could spoil them.
async fn showcase(store: &TestStore) -> ObjectId {
    let note = async |name: &str, text: &str| store.add("text/note", name, text).await;
    let tasks = note(
        "Umzug",
        "# Umzug\n- [x] Kisten besorgen\n- [x] Transporter mieten\n- [x] Nachsendeauftrag\n\
         - [ ] Strom ummelden\n- [ ] Zählerstände ablesen und an den Versorger schicken\n\
         - [ ] Internet kündigen\n- [ ] Schlüssel übergeben\n- [ ] Ummeldung beim Amt\n\
         - [ ] Nachbarn einladen",
    )
    .await;
    let formatted = note(
        "Reisenotizen",
        "# Rom im Mai\n\n## Ankommen\nDer Zug hält **mitten in der Stadt**, von dort zu Fuß.\n\n\
         - Forum am Morgen\n- Trastevere am Abend\n1. Karten vorher buchen\n\
         > Wer früh geht, sieht mehr.\n\n### Merken\nAdresse: `Via della Lungara 45`\n\
         Ein langer Absatz, der über mehrere Zeilen läuft und am unteren Rand der Kachel \
         zwischen zwei Zeilen endet, nie mitten in einer.",
    )
    .await;
    let photo = picture(store, "Skizze vom Balkon", [0x22, 0x70, 0x4B]).await;
    let collection = store
        .add("system/collection", "Balkon bepflanzen", "")
        .await;
    for name in [
        "Einkaufsliste",
        "Pflanzplan",
        "Idee für den Balkon",
        "Kosten",
    ] {
        let member = note(name, "").await;
        store.contain(collection, member).await;
    }
    let huge = note("Protokoll", &"Zeile ohne Ende. ".repeat(200_000)).await;
    let client = store.client();
    let raw = async |kind: &str, name: &str, data: &[u8]| {
        let origin = Origin::User;
        let created = client.create(kind, name, data, &[], origin, "test");
        created.await.unwrap().id
    };
    let broken = raw("image/png", "Kaputtes Bild", b"\x89PNG\r\n\x1a\nnonsense").await;
    let binary = raw("text/plain", "Kein Text", &[0xFF, 0xFE, 0, 1, 2, 3]).await;
    let small = note("Kleine Kachel", "Unverändert.").await;
    let tiles = [
        (tasks, "32 32 360 296"),
        (formatted, "416 32 360 296"),
        (photo, "800 32 384 296"),
        (collection, "32 352 320 208"),
        (broken, "376 352 264 160"),
        (huge, "664 352 264 208"),
        (small, "952 352"),
        (binary, "376 536 264 160"),
    ];
    let mut lines = String::from("1");
    for (object, at) in tiles {
        let id = synordel_appkit::values::object_id(&object);
        lines += &format!("\n{id} {at}");
    }
    let property = |name: &str, value| Property {
        name: name.into(),
        value,
    };
    let properties = [
        property("tiles", Value::Bytes(lines.into_bytes())),
        property("active", Value::Time(i64::MAX)),
    ];
    let (client, origin) = (store.client(), Origin::User);
    let kind = "system/context";
    let created = client.create(kind, "Schaufenster", &[], &properties, origin, "test");
    let context = created.await.unwrap().id;
    for (object, _) in tiles {
        store.contain(context, object).await;
    }
    tasks
}

/// Pictures of the large tiles in both looks and languages, at both sizes and
/// scales.
#[test]
fn large_tiles_show_what_is_in_their_objects() {
    block_on(async {
        let text = |value: &str| Value::Text(value.into());
        let cases = [
            ("large-de-dark", 1280, 800, "dark", "de-DE", 100),
            ("large-de-dark-1600", 1600, 1000, "dark", "de-DE", 100),
            ("large-de-light", 1280, 800, "light", "de-DE", 100),
            ("large-en-light", 1280, 800, "light", "en-US", 100),
            ("large-de-dark-200", 1280, 800, "dark", "de-DE", 200),
            ("large-de-dark-1600-200", 1600, 1000, "dark", "de-DE", 200),
        ];
        for (name, width, height, theme, language, scale) in cases {
            let store = TestStore::new().await;
            showcase(&store).await;
            let setup = Setup {
                width,
                height,
                greeted: false,
                settings: vec![
                    ("appearance.theme", text(theme)),
                    ("general.locale", text(language)),
                    ("appearance.scale", Value::Int(scale)),
                ],
            };
            let world = World::on(store, setup).await;
            world.shot(name).await;
            // Nothing is drawn while nothing happens; the clock may turn.
            let drawn = world.screen.presented.get();
            sleep(Duration::from_secs(1)).await;
            let more = world.screen.presented.get() - drawn;
            assert!(more <= 1, "{name}: {more} pictures while idle");
        }
    });
}

/// What is typed into a note is on its tile without a version of it.
#[test]
fn a_draft_is_on_the_tile_at_once() {
    block_on(async {
        let store = TestStore::new().await;
        let tasks = showcase(&store).await;
        let setup = Setup {
            greeted: false,
            ..Setup::default()
        };
        let world = World::on(store, setup).await;
        world.settle().await;
        let head = world.store.info(tasks).await.unwrap().head;
        // The tile of the note, below its name.
        let tile = |world: &World| {
            let rows = (130..360).flat_map(|y| (100..448).map(move |x| (x, y)));
            rows.map(|(x, y)| world.screen.at(x, y))
                .collect::<Vec<u32>>()
        };
        let before = tile(&world);
        let draft = Draft {
            base: head,
            change: Change {
                range: 0..0,
                text: "- [ ] Gerade getippt\n".into(),
            },
        };
        let access = Access {
            write: true,
            ..Access::default()
        };
        let client = world.store.client();
        let opened = client.open(tasks, access, "note").await.unwrap();
        let opened = opened.into_client();
        let start = std::time::Instant::now();
        opened.set_property(&draft.property()).await.unwrap();
        world
            .until("the typed task", async || tile(&world) != before)
            .await;
        let taken = start.elapsed();
        assert!(taken < Duration::from_secs(1), "{taken:?}");
        world.shot("draft-on-tile").await;
        assert_eq!(world.store.info(tasks).await.unwrap().head, head);
    });
}

/// A JPEG is seen on its tile, small and large, the way up the camera held it.
#[test]
fn a_photo_is_on_its_tile() {
    block_on(async {
        // Stored lying, red at the left; held upright, red is at the top.
        let (width, height) = (480, 320);
        let mut pixels = Vec::new();
        for _ in 0..height {
            for x in 0..width {
                pixels.extend(if x < width / 2 {
                    [200, 30, 30]
                } else {
                    [30, 160, 60]
                });
            }
        }
        let mut file = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut file, 90);
        // Exif with the orientation 6 alone.
        let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        encoder.add_app_segment(1, exif).unwrap();
        let color = jpeg_encoder::ColorType::Rgb;
        encoder.encode(&pixels, width, height, color).unwrap();

        let store = TestStore::new().await;
        let client = store.client();
        let origin = Origin::User;
        let photo = client.create("image/jpeg", "Foto", &file, &[], origin, "test");
        let photo = photo.await.unwrap().id;
        let id = synordel_appkit::values::object_id(&photo);
        let properties = [
            Property {
                name: "tiles".into(),
                value: Value::Bytes(format!("1\n{id} 200 100 384 360").into_bytes()),
            },
            Property {
                name: "active".into(),
                value: Value::Time(i64::MAX),
            },
        ];
        let kind = "system/context";
        let created = client.create(kind, "Fotos", &[], &properties, origin, "test");
        let context = created.await.unwrap().id;
        store.contain(context, photo).await;
        let setup = Setup {
            greeted: false,
            ..Setup::default()
        };
        let world = World::on(store, setup).await;

        // Red above green, both wide.
        let rows = |channel: fn(u32) -> bool| {
            let screen = &world.screen;
            let found = (0..800).filter(|&y| {
                let line = (0..1280).filter(|&x| channel(screen.at(x, y)));
                line.count() > 100
            });
            found.collect::<Vec<u32>>()
        };
        let red: fn(u32) -> bool = |pixel| {
            let [r, g, b] = [pixel >> 16 & 0xFF, pixel >> 8 & 0xFF, pixel & 0xFF];
            r > 180 && g < 60 && b < 60
        };
        let green: fn(u32) -> bool = |pixel| {
            let [r, g, b] = [pixel >> 16 & 0xFF, pixel >> 8 & 0xFF, pixel & 0xFF];
            r < 60 && g > 140 && b < 90
        };
        world
            .until("the photo on its tile", async || {
                !rows(red).is_empty() && !rows(green).is_empty()
            })
            .await;
        world.shot("photo-tile").await;
        let (red, green) = (rows(red), rows(green));
        assert!(red.last() < green.first(), "{red:?} {green:?}");
        assert!(red.len() > 60 && green.len() > 60);
    });
}

/// The text of the newest version.
async fn text_of(world: &World, object: ObjectId) -> String {
    let access = Access {
        read: true,
        ..Access::default()
    };
    let client = world.store.client();
    let opened = client.open(object, access, "test").await.unwrap();
    let data = opened.into_client();
    String::from_utf8(data.read(0, 32 << 10).await.unwrap()).unwrap()
}

/// The boxes of the first two open tasks on the tile of the showcase.
const BOX: (i32, i32) = (107, 158);
const NEXT_BOX: (i32, i32) = (107, 179);

async fn showcased() -> (World, ObjectId) {
    let store = TestStore::new().await;
    let tasks = showcase(&store).await;
    let setup = Setup {
        greeted: false,
        ..Setup::default()
    };
    let world = World::on(store, setup).await;
    world.settle().await;
    (world, tasks)
}

async fn until_text(world: &World, note: ObjectId, wanted: &str) {
    world
        .until(wanted, async || text_of(world, note).await.contains(wanted))
        .await;
    world.settle().await;
}

#[test]
fn a_task_is_ticked_on_its_tile_with_one_click() {
    block_on(async {
        let (world, note) = showcased().await;
        let before = places(&world, "Schaufenster").await;
        world.click(BOX.0, BOX.1).await;
        until_text(&world, note, "- [x] Strom ummelden").await;
        world.shot("ticked-on-tile").await;
        assert!(text_of(&world, note).await.contains("- [ ] Internet"));
        // Neither moved nor opened.
        assert_eq!(places(&world, "Schaufenster").await, before);
        assert!(world.windows().await.is_empty());
        world.key("ctrl+z").await;
        until_text(&world, note, "- [ ] Strom ummelden").await;
    });
}

#[test]
fn a_double_click_on_a_box_ticks_one_task_and_opens_nothing() {
    block_on(async {
        let (world, note) = showcased().await;
        world.double_click(BOX.0, BOX.1).await;
        until_text(&world, note, "- [x] Strom ummelden").await;
        sleep(Duration::from_millis(300)).await;
        let text = text_of(&world, note).await;
        assert!(text.contains("- [ ] Zählerstände"), "{text}");
        assert!(world.windows().await.is_empty());
        // Beside the boxes the tile opens as ever.
        world.open(300, 340).await;
    });
}

#[test]
fn a_box_dragged_leaves_the_tile_where_it_is() {
    block_on(async {
        let (world, _) = showcased().await;
        let before = places(&world, "Schaufenster").await;
        world
            .drag(NEXT_BOX, (NEXT_BOX.0 + 200, NEXT_BOX.1 + 200))
            .await;
        world.settle().await;
        assert_eq!(places(&world, "Schaufenster").await, before);
    });
}

#[test]
fn tasks_on_a_tile_are_ticked_by_keyboard() {
    block_on(async {
        let (world, note) = showcased().await;
        // The first tile, into its list, one down and ticked.
        world.key("right").await;
        world.key("space").await;
        world.key("down").await;
        world.shot("task-by-keyboard").await;
        world.key("space").await;
        until_text(&world, note, "- [x] Zählerstände").await;
        assert!(text_of(&world, note).await.contains("- [ ] Strom"));
        world.key("ctrl+z").await;
        until_text(&world, note, "- [ ] Zählerstände").await;
        // Enter still opens the tile.
        world.key("enter").await;
        world
            .until("the note", async || world.windows().await.len() == 1)
            .await;
    });
}

#[test]
fn a_tick_keeps_what_is_being_typed() {
    block_on(async {
        let (world, note) = showcased().await;
        let head = world.store.info(note).await.unwrap().head;
        let draft = Draft {
            base: head,
            change: Change {
                range: 0..0,
                text: "Gerade getippt\n".into(),
            },
        };
        let access = Access {
            write: true,
            ..Access::default()
        };
        let client = world.store.client();
        let opened = client.open(note, access, "note").await.unwrap();
        let opened = opened.into_client();
        opened.set_property(&draft.property()).await.unwrap();
        world.settle().await;
        // The typed line is no task, so the first box stays where it was.
        world.click(BOX.0, BOX.1).await;
        until_text(&world, note, "- [x] Strom ummelden").await;
        let text = text_of(&world, note).await;
        assert!(text.starts_with("Gerade getippt\n# Umzug"), "{text}");
    });
}

#[test]
fn tidying_up_takes_sizes_along_and_is_taken_back() {
    block_on(async {
        let (world, _) = showcased().await;
        let before = places(&world, "Schaufenster").await;
        world.right_click(900, 650).await;
        world.settle().await;
        for key in ["down", "down", "down", "enter"] {
            world.key(key).await;
        }
        world
            .until("new places", async || {
                places(&world, "Schaufenster").await != before
            })
            .await;
        world.shot("tidied").await;
        world.key("ctrl+z").await;
        let old = |mut lines: Vec<String>| {
            lines.sort();
            lines
        };
        world
            .until("the old places", async || {
                old(places(&world, "Schaufenster").await) == old(before.clone())
            })
            .await;
    });
}
