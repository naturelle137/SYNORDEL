//! Behaviour of the widgets as a user meets it: pointer, keyboard, focus.

use std::rc::Rc;
use std::time::Duration;

use synordel_ui::testing::{Setup, Stage};
use synordel_ui::*;

/// Records messages and shows whatever the test wants.
struct Probe {
    view: fn(&Probe) -> Element<Msg>,
    log: Vec<Msg>,
    text: String,
    on: bool,
    value: f32,
    choice: usize,
    selection: Selection,
    dialog: bool,
    buffer: TextBuffer,
}

#[derive(Clone, Debug, PartialEq)]
enum Msg {
    Press(&'static str),
    Text(String),
    On(bool),
    Value(f32),
    Choice(usize),
    Select(Selection),
    Activate(usize),
    Sort(usize, bool),
    Dialog(bool),
    Toast,
    Edited,
    Copy,
    Later(&'static str),
    Tick,
}

impl App for Probe {
    type Message = Msg;

    fn view(&self, _: &Cx) -> Element<Msg> {
        (self.view)(self)
    }

    fn update(&mut self, message: Msg, _: &Cx) -> Task<Msg> {
        self.log.push(message.clone());
        match message {
            Msg::Text(text) => self.text = text,
            Msg::On(on) => self.on = on,
            Msg::Value(value) => self.value = value,
            Msg::Choice(choice) => self.choice = choice,
            Msg::Select(selection) => self.selection = selection,
            Msg::Dialog(open) => self.dialog = open,
            Msg::Toast => {
                return Task::toast(Toast::new("Fertig").action("Zurück", Msg::Press("undo")));
            }
            Msg::Copy => return Task::copy("aus der Anwendung"),
            Msg::Later(key) => {
                return Task::after(Duration::from_millis(100), Msg::Tick).keyed(key);
            }
            _ => {}
        }
        Task::none()
    }
}

fn stage(view: fn(&Probe) -> Element<Msg>) -> Stage<Probe> {
    let probe = Probe {
        view,
        log: Vec::new(),
        text: String::new(),
        on: false,
        value: 0.0,
        choice: 0,
        selection: Selection::none(),
        dialog: false,
        buffer: TextBuffer::new(""),
    };
    let setup = Setup {
        width: 400,
        height: 300,
        ..Setup::default()
    };
    Stage::new(probe, setup)
}

fn press(name: &'static str) -> Button<Msg> {
    button(name).on_press(Msg::Press(name))
}

fn focused(stage: &Stage<Probe>) -> Option<String> {
    let list = stage.ui.describe();
    list.into_iter()
        .find(|d| d.focused)
        .map(|d| d.semantics.label)
}

#[test]
fn button_needs_press_and_release_on_it() {
    let mut s = stage(|_| row![press("a"), press("b"), button("c")].gap(8).into());
    s.click("a");
    assert_eq!(s.app().log, [Msg::Press("a")]);
    // Leaving before the release takes the click back.
    s.hover("a");
    s.press(PointerButton::Left, 1);
    s.hover("b");
    s.release(PointerButton::Left);
    // A disabled button does nothing.
    s.click("c");
    assert_eq!(s.app().log.len(), 1);
}

#[test]
fn tab_walks_through_everything_that_can_be_used() {
    let mut s = stage(|p| {
        col![
            press("a"),
            button("disabled"),
            text("only text"),
            checkbox("b", p.on).on_change(Msg::On),
            text_field("").label("c").on_input(Msg::Text),
        ]
        .into()
    });
    let mut order = Vec::new();
    for _ in 0..4 {
        s.key(Key::Tab);
        order.push(focused(&s).unwrap());
    }
    assert_eq!(order, ["a", "b", "c", "a"]);
    s.keys("Shift+Tab");
    assert_eq!(focused(&s).as_deref(), Some("c"));
    s.keys("Shift+Tab");
    s.key(Key::Space);
    assert_eq!(s.app().log, [Msg::On(true)]);
    s.keys("Shift+Tab");
    s.key(Key::Enter);
    assert_eq!(s.app().log.last(), Some(&Msg::Press("a")));
}

fn with_dialog(p: &Probe) -> Element<Msg> {
    let open = p.dialog.then(|| {
        dialog("Sicher?")
            .cancel("Nein", Msg::Dialog(false))
            .confirm("Ja", Msg::Press("yes"))
    });
    stack![col![
        press("below"),
        button("open").on_press(Msg::Dialog(true)),
    ]]
    .push_some(open)
    .into()
}

#[test]
fn dialog_keeps_the_input_and_gives_the_focus_back() {
    let mut s = stage(with_dialog);
    s.click("open");
    s.rest();
    assert_eq!(focused(&s).as_deref(), Some("Nein"));
    for _ in 0..4 {
        s.key(Key::Tab);
        assert_ne!(focused(&s).as_deref(), Some("below"));
    }
    s.click_at(20, 10);
    assert!(!s.app().log.contains(&Msg::Press("below")));
    s.key(Key::Escape);
    assert_eq!(s.app().log.last(), Some(&Msg::Dialog(false)));
    s.rest();
    assert_eq!(focused(&s).as_deref(), Some("open"));
    // Enter confirms unless a control inside takes it.
    s.key(Key::Enter);
    s.keys("Shift+Tab");
    assert_eq!(focused(&s).as_deref(), Some("Ja"));
    s.key(Key::Enter);
    assert_eq!(s.app().log.last(), Some(&Msg::Press("yes")));
}

#[test]
fn menu_by_keyboard_and_pointer() {
    let mut s = stage(|_| {
        let menu = menu_button("Mehr", || {
            Menu::new()
                .item("Eins", Msg::Press("one"))
                .item("Zwei", Msg::Press("two"))
                .enabled(false)
                .separator()
                .submenu("Unter", Menu::new().item("Drei", Msg::Press("three")))
        });
        row![menu, spacer()].align_items(Align::Start).into()
    });
    s.key(Key::Tab);
    s.key(Key::Enter);
    s.keys("Down");
    s.keys("Down");
    s.keys("Right");
    s.keys("Down");
    s.keys("Enter");
    assert_eq!(s.app().log, [Msg::Press("three")]);
    assert!(s.find("Eins").is_none(), "the menu is closed");
    // Escape closes one level after the other; the focus stays.
    s.key(Key::Enter);
    s.keys("U");
    s.keys("Right");
    assert!(s.find("Drei").is_some());
    s.key(Key::Escape);
    assert!(s.find("Drei").is_none() && s.find("Eins").is_some());
    s.key(Key::Escape);
    assert_eq!(focused(&s).as_deref(), Some("Mehr"));
    // A click outside only closes.
    s.click("Mehr");
    s.click_at(390, 290);
    assert!(s.find("Eins").is_none());
    assert_eq!(s.app().log.len(), 1);
}

#[test]
fn toast_offers_undo_and_leaves() {
    let mut s = stage(|_| button("do").on_press(Msg::Toast).into());
    s.click("do");
    s.click("Zurück");
    assert_eq!(s.app().log, [Msg::Toast, Msg::Press("undo")]);
    assert!(s.find("Fertig").is_none(), "answered");
    s.click("do");
    s.advance(7000);
    assert!(s.find("Fertig").is_some());
    s.advance(1500);
    assert!(s.find("Fertig").is_none());
    // It waits while the pointer is on it.
    s.click("do");
    s.hover("Fertig");
    s.advance(20_000);
    assert!(s.find("Fertig").is_some());
    s.move_to(5, 5);
    s.advance(9000);
    assert!(s.find("Fertig").is_none());
}

#[test]
fn tooltip_follows_pointer_and_focus() {
    let view = |_: &Probe| {
        row![
            icon_button("pin", "Anheften").on_press(Msg::Toast),
            spacer()
        ]
        .into()
    };
    let mut s = stage(view);
    let shown = |s: &mut Stage<Probe>| {
        let before = s.image().pixels().to_vec();
        s.advance(700);
        before != s.image().pixels()
    };
    s.hover("Anheften");
    assert!(shown(&mut s));
    s.move_to(300, 200);
    s.key(Key::Tab);
    assert!(shown(&mut s));
}

fn field(p: &Probe) -> Element<Msg> {
    col![
        text_field(p.text.as_str())
            .label("feld")
            .on_input(Msg::Text)
            .on_submit(Msg::Press("submit")),
    ]
    .into()
}

#[test]
fn text_field_edits_like_on_a_pc() {
    let mut s = stage(field);
    s.click("feld");
    s.type_text("Hallo Welt");
    assert_eq!(s.app().text, "Hallo Welt");
    s.keys("Ctrl+Backspace");
    assert_eq!(s.app().text, "Hallo ");
    s.keys("Ctrl+Z");
    assert_eq!(s.app().text, "Hallo Welt");
    s.keys("Shift+Home");
    s.keys("Ctrl+X");
    assert_eq!(
        (s.app().text.as_str(), s.clipboard.as_str()),
        ("", "Hallo Welt")
    );
    s.keys("Ctrl+V");
    s.keys("Ctrl+V");
    assert_eq!(s.app().text, "Hallo WeltHallo Welt");
    s.key(Key::Enter);
    assert_eq!(s.app().log.last(), Some(&Msg::Press("submit")));
    // Double click selects a word, the context menu cuts it.
    s.hover("feld");
    s.move_to(30, 12);
    s.click_here(PointerButton::Left, 2);
    s.click_here(PointerButton::Right, 1);
    // Undo is possible, redo is not: the second entry is "cut".
    s.key(Key::Down);
    s.key(Key::Down);
    s.key(Key::Enter);
    assert_eq!(s.clipboard, "Hallo");
    assert_eq!(s.app().text, " WeltHallo Welt");
}

#[test]
fn application_text_replaces_the_field() {
    let mut s = stage(field);
    s.click("feld");
    s.type_text("abc");
    let time = Time {
        monotonic: Duration::from_secs(100),
        wall: 0,
    };
    s.ui.send_message(Msg::Text("neu".into()), time);
    s.type_text("!");
    assert_eq!(s.app().text, "neu!");
}

#[test]
fn slider_choice_and_toggle() {
    let mut s = stage(|p| {
        col![
            slider(p.value, 0.0, 10.0)
                .step(1.0)
                .label("wert")
                .on_change(Msg::Value),
            segmented(["x", "y", "z"], p.choice).on_select(Msg::Choice),
            select(["rot", "grün", "blau"], p.choice).on_select(Msg::Choice),
            toggle("an", p.on).on_change(Msg::On),
        ]
        .align_items(Align::Start)
        .into()
    });
    s.key(Key::Tab);
    s.key(Key::Right);
    s.key(Key::Right);
    s.key(Key::End);
    assert_eq!(s.app().value, 10.0);
    s.drag((190, 12), (10, 12));
    assert_eq!(s.app().value, 0.0);
    s.key(Key::Tab);
    s.key(Key::Right);
    assert_eq!(s.app().choice, 1);
    s.key(Key::Tab);
    s.key(Key::Space);
    s.key(Key::Down);
    s.key(Key::Enter);
    assert_eq!(s.app().choice, 2);
    s.click("an");
    assert!(s.app().on);
}

fn long_list(p: &Probe) -> Element<Msg> {
    list(100_000, |row| text(format!("Zeile {}", row.index)))
        .label("liste")
        .selection(&p.selection)
        .multiple()
        .names(|i| format!("Zeile {i}"))
        .on_select(Msg::Select)
        .on_activate(Msg::Activate)
        .into()
}

#[test]
fn list_builds_only_visible_rows() {
    let mut s = stage(long_list);
    assert!(s.ui.describe().len() <= 12);
    s.click("Zeile 3");
    assert_eq!(s.app().selection, Selection::single(3));
    s.key(Key::End);
    s.rest();
    assert!(s.find("Zeile 99999").is_some());
    assert!(s.ui.describe().len() <= 12);
    s.keys("Shift+Up");
    s.keys("Shift+PageUp");
    assert_eq!(s.app().selection.len(), 10);
    s.key(Key::Enter);
    assert!(matches!(s.app().log.last(), Some(Msg::Activate(_))));
    s.keys("Ctrl+A");
    assert_eq!(s.app().selection.len(), 100_000);
}

#[test]
fn list_of_millions_ends_exactly() {
    let mut s = stage(|_| list(5_000_001, |row| text(format!("Zeile {}", row.index))).into());
    s.key(Key::Tab);
    s.key(Key::End);
    s.rest();
    assert_eq!(s.find("Zeile 5000000").unwrap().rect.bottom(), 300 - 7);
    s.wheel(1);
    s.rest();
    assert_eq!(
        s.find("Zeile 4999990").unwrap().rect.y % 32,
        (300 - 7 - 18) % 32
    );
}

#[test]
fn list_selection_with_modifiers() {
    let hold = |control, shift| Modifiers {
        control,
        shift,
        ..Modifiers::NONE
    };
    let mut s = stage(long_list);
    s.click("Zeile 1");
    s.hold(hold(true, false));
    s.click("Zeile 4");
    s.click("Zeile 6");
    s.click("Zeile 4");
    let chosen = |s: &Stage<Probe>| s.app().selection.iter().collect::<Vec<_>>();
    assert_eq!(chosen(&s), [1, 6]);
    s.hold(hold(false, true));
    s.click("Zeile 2");
    assert_eq!(chosen(&s), [2, 3, 4]);
    s.hold(Modifiers::NONE);
    // A plain click on one of several selects it on release, a right click
    // keeps them for the menu.
    s.hover("Zeile 3");
    s.click_here(PointerButton::Right, 1);
    assert_eq!(chosen(&s), [2, 3, 4]);
    s.press(PointerButton::Left, 1);
    assert_eq!(chosen(&s), [2, 3, 4]);
    s.release(PointerButton::Left);
    assert_eq!(chosen(&s), [3]);
    // Typing jumps.
    s.type_text("zeile 7");
    assert_eq!(chosen(&s), [7]);
}

#[test]
fn table_sorts_and_resizes() {
    let mut s = stage(|p| {
        table(
            [
                Column::new("Name").sortable(),
                Column::new("Größe").width(120).right(),
            ],
            5,
            |row, column| text(format!("{}/{column}", row.index)),
        )
        .sorted(p.choice, p.on)
        .on_sort(Msg::Sort)
        .into()
    });
    s.click_at(40, 16);
    assert_eq!(s.app().log, [Msg::Sort(0, true)]);
    // The second column cannot be sorted.
    s.click_at(350, 16);
    assert_eq!(s.app().log.len(), 1);
    let left = |s: &Stage<Probe>| s.find("2/1").unwrap().rect.right();
    assert_eq!(left(&s), 400 - 12);
    s.drag((280, 16), (200, 16));
    assert_eq!(left(&s), 320 - 12);
}

#[test]
fn focus_scrolls_into_view() {
    let mut s = stage(|_| {
        let rows = (0..40).map(|i| button(format!("Knopf {i}")).on_press(Msg::Choice(i)).into());
        scroll(column(rows)).into()
    });
    for _ in 0..30 {
        s.key(Key::Tab);
    }
    s.rest();
    let rect = s.find("Knopf 29").unwrap().rect;
    assert_eq!((rect.h, rect.bottom() <= 300), (32, true));
    s.keys("PageUp");
    s.wheel(20);
    s.rest();
    assert_eq!(s.find("Knopf 0").unwrap().rect.y, 0);
}

#[test]
fn split_moves_its_border() {
    let mut s = stage(|_| {
        split(text("links"), text("rechts").wrap())
            .initial(100)
            .least(80, 80)
            .into()
    });
    let edge = |s: &Stage<Probe>| s.find("rechts").unwrap().rect.x;
    assert_eq!(edge(&s), 101);
    s.drag((101, 50), (201, 50));
    assert_eq!(edge(&s), 201);
    s.drag((201, 50), (5, 50));
    assert_eq!(edge(&s), 81);
}

#[test]
fn tasks_timers_and_clipboard() {
    let mut s = stage(|_| {
        col![
            button("copy").on_press(Msg::Copy),
            button("later").on_press(Msg::Later("save")),
        ]
        .into()
    });
    s.click("copy");
    assert_eq!(s.clipboard, "aus der Anwendung");
    // Only the last of several waits counts.
    s.click("later");
    s.advance(60);
    s.click("later");
    s.advance(60);
    assert!(!s.app().log.contains(&Msg::Tick));
    s.advance(60);
    let ticks = s.app().log.iter().filter(|m| **m == Msg::Tick).count();
    assert_eq!(ticks, 1);
}

#[test]
fn keys_and_state_follow_the_row() {
    // The first row goes away; the scrolled, focused second one stays itself.
    let view = |p: &Probe| {
        let rows = [("a", 1usize), ("b", 2)];
        let shown = rows.into_iter().filter(|r| !p.on || r.0 != "a");
        let fields =
            shown.map(|(name, key)| text_field("").label(name).on_input(Msg::Text).key(key));
        column(fields)
            .element()
            .shortcut(Shortcut::ctrl('d'), Msg::On(true))
    };
    let mut s = stage(view);
    s.click("b");
    s.keys("Ctrl+D");
    assert!(s.find("a").is_none());
    assert_eq!(focused(&s).as_deref(), Some("b"));
}

#[test]
fn a_held_key_does_things_once() {
    let mut s = stage(|p| {
        let selection = p.log.iter().rev().find_map(|m| match m {
            Msg::Select(selection) => Some(selection.clone()),
            _ => None,
        });
        list(5, |row| text(row.index.to_string()))
            .label("rows")
            .selection(&selection.unwrap_or_default())
            .on_select(Msg::Select)
            .on_activate(Msg::Activate)
            .element()
            .fill()
            .shortcut(Shortcut::key(Key::Delete), Msg::On(true))
            .shortcut(Shortcut::key(Key::PageDown), Msg::Tick)
    });
    s.keys("Tab");
    s.hold_key(Key::Down, 2);
    s.hold_key(Key::Enter, 5);
    s.hold_key(Key::Delete, 5);
    let log = &s.app().log;
    // Three steps down from nothing, then opened once.
    let opened = log.iter().filter(|m| matches!(m, Msg::Activate(_)));
    assert_eq!(opened.collect::<Vec<_>>(), [&Msg::Activate(2)]);
    assert_eq!(log.iter().filter(|m| **m == Msg::On(true)).count(), 1);
}

#[test]
fn a_disabled_button_has_no_keys() {
    let mut s = stage(|p| {
        button("on")
            .enabled(!p.on)
            .on_press(Msg::On(true))
            .shortcut(Shortcut::ctrl('d'), Msg::On(true))
    });
    s.keys("Ctrl+D");
    s.keys("Ctrl+D");
    let presses = s.app().log.iter().filter(|m| **m == Msg::On(true)).count();
    assert_eq!(presses, 1);
}

fn note(p: &Probe) -> Element<Msg> {
    editor(&p.buffer)
        .label("text")
        .on_change(Msg::Edited)
        .margins(0, 0)
        .into()
}

#[test]
fn editor_moves_by_visible_lines() {
    let mut s = stage(note);
    s.click_at(10, 10);
    s.type_text("erste\nzweite Zeile\ndrei");
    let caret = |s: &Stage<Probe>| s.app().buffer.read().selection().caret;
    s.key(Key::Up);
    s.key(Key::End);
    assert_eq!(caret(&s), "erste\nzweite Zeile".len());
    // The column is kept across a shorter line.
    s.key(Key::Up);
    assert_eq!(caret(&s), 5);
    s.key(Key::Down);
    assert_eq!(caret(&s), "erste\nzweite Zeile".len());
    s.keys("Shift+Ctrl+Home");
    s.type_text("neu ");
    assert_eq!(s.app().buffer.text(), "neu \ndrei");
    // Typing over a selection is one step.
    s.keys("Ctrl+Z");
    assert_eq!(s.app().buffer.text(), "erste\nzweite Zeile\ndrei");
    s.keys("Ctrl+Shift+Z");
    assert!(s.app().buffer.text().starts_with("neu"));
}

#[test]
fn editor_selects_with_the_pointer() {
    let mut s = stage(note);
    s.app()
        .buffer
        .edit(|d| d.replace_all("ein paar Wörter\nnoch eine Zeile\n"));
    s.click_at(5, 10);
    s.click_here(PointerButton::Left, 2);
    s.keys("Ctrl+C");
    assert_eq!(s.clipboard, "ein");
    s.move_to(40, 30);
    s.click_here(PointerButton::Left, 3);
    s.keys("Ctrl+C");
    assert_eq!(s.clipboard, "noch eine Zeile");
    s.drag((1, 10), (1, 30));
    s.keys("Ctrl+C");
    assert_eq!(s.clipboard, "ein paar Wörter\n");
}

/// A press on the box of a task says where it is and leaves the caret alone.
#[test]
fn editor_boxes_can_be_pressed() {
    let mut s = stage(|p| {
        let style = |line: &str| {
            let mark = |sign| Mark {
                range: 0..2,
                role: None,
                tone: None,
                sign: Some(sign),
            };
            match line.as_bytes().first() {
                Some(b'o') => vec![mark(Sign::Box { ticked: false })],
                Some(b'-') => vec![mark(Sign::Bullet)],
                _ => Vec::new(),
            }
        };
        editor(&p.buffer)
            .label("text")
            .on_change(Msg::Edited)
            .on_sign(Msg::Choice)
            .styled(style)
            .margins(0, 0)
            .into()
    });
    let text = "- eins\no zwei\n";
    s.app().buffer.edit(|d| d.replace_all(text));
    // Reading text: 15/22
    let height = 22;
    let caret = s.app().buffer.read().selection().caret;
    s.click_at(5, height + height / 2);
    assert_eq!(s.app().log.last(), Some(&Msg::Choice(7)));
    assert_eq!(s.app().buffer.read().selection().caret, caret);
    // Beside the box, and on other signs, it is an ordinary press.
    s.click_at(5, height / 2);
    s.click_at(60, height + height / 2);
    let presses = s.app().log.iter().filter(|m| matches!(m, Msg::Choice(_)));
    assert_eq!(presses.count(), 1);
    assert!(s.repaint_error().0 <= 2);
}

/// Opening, typing and jumping in a megabyte shape only what is on screen.
#[test]
fn editor_handles_a_megabyte() {
    let line = "Ein Absatz mit genug Wörtern, um in dieser Breite mehrere Zeilen zu füllen. ";
    let text = format!("{}\n", line.repeat(3)).repeat((1 << 20) / (3 * line.len() + 1));
    let mut s = stage(note);
    s.app().buffer.edit(|d| d.replace_all(&text));
    s.click_at(10, 10);
    let shaped = |s: &mut Stage<Probe>, act: &dyn Fn(&mut Stage<Probe>)| {
        let before = s.ui.stats().texts;
        act(s);
        s.ui.stats().texts - before
    };
    for (what, most, act) in [
        (
            "typing",
            12,
            &(|s: &mut Stage<Probe>| s.type_text("Hallo")) as &dyn Fn(&mut Stage<Probe>),
        ),
        ("jump to the end", 20, &|s| s.keys("Ctrl+End")),
        ("typing at the end", 12, &|s| s.type_text("Hallo")),
        ("wheel", 20, &|s| {
            s.wheel(5);
            s.rest();
        }),
        ("drag the bar", 40, &|s| s.drag((396, 280), (396, 120))),
        ("undo", 20, &|s| s.keys("Ctrl+Z")),
    ] {
        let count = shaped(&mut s, act);
        assert!(count <= most, "{what}: {count} texts");
    }
    assert!(s.repaint_error().0 <= 2);
    // One paragraph of a megabyte is no different.
    s.app()
        .buffer
        .edit(|d| d.replace_all(&"wort ".repeat(200_000)));
    s.keys("Ctrl+End");
    let count = shaped(&mut s, &|s| s.type_text("abc"));
    assert!(count <= 8, "{count} texts");
}

#[test]
fn picture_stays_equal_for_an_equal_view() {
    let mut s = stage(|_| {
        let picture = Rc::new(gfx::Image::new(10, 10));
        col![
            press("a"),
            sparkline([1.0, 2.0]),
            custom(move |cx| cx.picture(&picture, cx.area()))
        ]
        .into()
    });
    s.hover("a");
    s.rest();
    // The new view makes a new picture, but everything else is the same.
    s.key(Key::Enter);
    let damage = s.ui.stats().damage;
    assert!(damage <= 400 * 300, "{damage}");
}

#[test]
fn closing_ends_the_application() {
    let mut s = stage(|_| text("x").into());
    s.input(Input::CloseRequested);
    assert!(s.closed);
}

// ---- the field: tiles that are resized ---------------------------------------

struct Board {
    tiles: Vec<Bounds>,
    pan: (i32, i32),
    opened: u32,
}

#[derive(Clone)]
enum Act {
    Select,
    Move(Vec<(u64, i32, i32)>),
    Resize(Vec<Bounds>),
    View((i32, i32)),
    Open,
}

/// Tiles of this height and more show a text.
const WITH_TEXT: i32 = 100;

impl App for Board {
    type Message = Act;

    fn view(&self, _: &Cx) -> Element<Act> {
        let text: Rc<str> = (0..60)
            .map(|n| format!("Zeile {n}\n"))
            .collect::<String>()
            .into();
        let tiles = self.tiles.iter().map(|&(id, x, y, w, h)| {
            let content: Element<Act> = match h >= WITH_TEXT {
                true => excerpt(text.clone()).into(),
                false => synordel_ui::text(format!("Kachel {id}")).into(),
            };
            Tile::custom(id, (x, y), (w, h), format!("Kachel {id}"), content)
        });
        let selected: Vec<u64> = vec![1];
        synordel_ui::field(tiles)
            .selected(&selected)
            .on_select(|_| Act::Select)
            .on_move(Act::Move)
            .on_resize((240, 56), (640, 480), Act::Resize)
            .on_view(Act::View)
            .on_activate(|_| Act::Open)
            .autofocus()
    }

    fn update(&mut self, message: Act, _: &Cx) -> Task<Act> {
        match message {
            Act::Select => {}
            Act::Move(moved) => {
                for (id, x, y) in moved {
                    let tile = self.tiles.iter_mut().find(|t| t.0 == id).unwrap();
                    (tile.1, tile.2) = (x, y);
                }
            }
            Act::Resize(resized) => {
                for new in resized {
                    *self.tiles.iter_mut().find(|t| t.0 == new.0).unwrap() = new;
                }
            }
            Act::View(pan) => self.pan = pan,
            Act::Open => self.opened += 1,
        }
        Task::none()
    }
}

fn board(tiles: Vec<Bounds>) -> Stage<Board> {
    let setup = Setup {
        width: 800,
        height: 600,
        ..Setup::default()
    };
    Stage::new(
        Board {
            tiles,
            pan: (0, 0),
            opened: 0,
        },
        setup,
    )
}

#[test]
fn a_tile_is_resized_at_its_edges_in_steps_of_the_grid() {
    let mut s = board(vec![(1, 80, 80, 240, 56)]);
    let tile = |s: &Stage<Board>| s.app().tiles[0];
    // Right and lower corner.
    s.drag((318, 134), (318 + 83, 134 + 101));
    assert_eq!(tile(&s), (1, 80, 80, 320, 160));
    assert_eq!(s.app().pan, (0, 0));
    // The left edge moves the corner, the right side stays.
    s.drag((81, 160), (41, 160));
    assert_eq!(tile(&s), (1, 40, 80, 360, 160));
    // The upper one, and no smaller than the smallest.
    s.drag((200, 81), (200, 400));
    assert_eq!(tile(&s), (1, 40, 184, 360, 56));
    // No larger than the largest.
    s.drag((398, 238), (790, 599));
    assert_eq!(tile(&s), (1, 40, 184, 640, 416));
    // The middle still moves, and two clicks at the edge still open.
    s.drag((300, 300), (308, 292));
    assert_eq!(tile(&s), (1, 48, 176, 640, 416));
    s.move_to(50, 300);
    assert_eq!(s.cursor, Cursor::ResizeHorizontal);
    s.click_here(PointerButton::Left, 2);
    assert_eq!(s.app().opened, 1);
}

#[test]
fn a_tile_is_resized_with_the_keyboard() {
    let mut s = board(vec![(1, 80, 80, 240, 56)]);
    s.keys("Ctrl+Shift+Down");
    s.keys("Ctrl+Shift+Right");
    s.keys("Ctrl+Shift+Right");
    s.keys("Ctrl+Shift+Left");
    s.keys("Ctrl+Shift+Left");
    s.keys("Ctrl+Shift+Left");
    s.keys("Ctrl+Shift+Up");
    s.keys("Ctrl+Shift+Up");
    assert_eq!(s.app().tiles[0], (1, 80, 80, 240, 56));
    s.keys("Ctrl+Shift+Down");
    s.keys("Ctrl+Right");
    assert_eq!(s.app().tiles[0], (1, 88, 80, 240, 64));
}

#[test]
fn the_application_learns_how_far_the_field_has_moved() {
    let mut s = board(vec![(1, 80, 80, 240, 56), (2, 80, 1200, 240, 56)]);
    s.move_to(600, 300);
    s.wheel(-3);
    s.rest();
    assert!(s.app().pan.1 < 0, "{:?}", s.app().pan);
}

#[test]
fn a_field_that_grows_again_shows_its_tiles_at_their_places() {
    let mut s = board(vec![(1, 80, 80, 240, 56), (2, 80, 560, 240, 56)]);
    let size = |s: &mut Stage<Board>, width, height| {
        s.configure(|surface| (surface.width, surface.height) = (width, height));
        s.rest();
    };
    size(&mut s, 960, 320);
    s.move_to(600, 100);
    s.wheel(-3);
    s.rest();
    assert!(s.app().pan.1 < 0, "{:?}", s.app().pan);
    size(&mut s, 960, 640);
    // The application hears of it with the next input.
    s.move_to(601, 100);
    assert_eq!(s.app().pan, (0, 0));
}

/// Moving, resizing and scrolling among a hundred tiles shapes no text anew.
#[test]
fn many_large_tiles_are_not_laid_out_again() {
    let tiles = (0..100).map(|n| {
        let (column, row) = (n % 4, n / 4);
        let height = if n % 3 == 0 { 144 } else { 56 };
        (n as u64 + 1, 16 + column * 256, 16 + row * 160, 240, height)
    });
    let mut s = board(tiles.collect());
    let shaped = s.ui.stats().texts;
    s.drag((100, 100), (180, 140));
    s.keys("Ctrl+Shift+Down");
    assert!(
        s.ui.stats().texts - shaped < 40,
        "{}",
        s.ui.stats().texts - shaped
    );
    s.wheel(2);
    s.rest();
    s.wheel(-2);
    s.rest();
    let back = s.ui.stats().texts;
    s.wheel(2);
    s.rest();
    assert_eq!(s.ui.stats().texts, back);
}

/// An excerpt ends between two lines.
#[test]
fn an_excerpt_never_cuts_a_line() {
    let height_of = |height: i32| {
        let s = board(vec![(1, 80, 80, 240, height)]);
        let image = s.image();
        let pixel = |x: u32, y: u32| image.pixels()[(y * image.width() + x) as usize];
        let ground = pixel(300, 80 + height as u32 - 4);
        let painted = |y: &u32| (90..300).any(|x| pixel(x, *y) != ground);
        (80..80 + height as u32 - 2).rev().find(painted).unwrap()
    };
    // The last line is the same one while the next does not fit whole.
    // Lines of 18: the ninth would end at 162.
    let last = height_of(150);
    for height in 151..162 {
        assert_eq!(height_of(height), last, "{height}");
    }
    assert!(height_of(166) > last);
}

/// In a list without blank lines every row of pixels of a box means that box,
/// not the one of the line beside it.
#[test]
fn an_excerpt_box_is_pressed_up_to_its_edges() {
    for scale in [100, 200] {
        let probe = Probe {
            view: |_| {
                let style = |_: &str| {
                    vec![Mark {
                        range: 0..2,
                        role: None,
                        tone: None,
                        sign: Some(Sign::Box { ticked: false }),
                    }]
                };
                excerpt("o eins\no zwei\no drei")
                    .styled(style)
                    .on_sign(Msg::Choice)
                    .into()
            },
            log: Vec::new(),
            text: String::new(),
            on: false,
            value: 0.0,
            choice: 0,
            selection: Selection::none(),
            dialog: false,
            buffer: TextBuffer::new(""),
        };
        let setup = Setup {
            width: 400,
            height: 300,
            scale,
            ..Setup::default()
        };
        let mut s = Stage::new(probe, setup);
        // The boxes as the picture shows them, down the middle of their column.
        let image = s.image();
        let x = 7 * scale / 100;
        let pixel = |y: u32| image.pixels()[(y * image.width() + x) as usize];
        let ground = pixel(image.height() - 1);
        let mut boxes: Vec<(u32, u32)> = Vec::new();
        for y in (0..image.height()).filter(|&y| pixel(y) != ground) {
            match boxes.last_mut() {
                Some(last) if last.1 + 1 == y => last.1 = y,
                _ => boxes.push((y, y)),
            }
        }
        assert_eq!(boxes.len(), 3, "{scale} %: {boxes:?}");
        for (line, (top, bottom)) in boxes.into_iter().enumerate() {
            assert_eq!(bottom - top + 1, 14 * scale / 100, "{scale} %");
            for y in [top, bottom] {
                s.click_pixel(x as i32, y as i32);
                let pressed = s.app().log.last();
                assert_eq!(pressed, Some(&Msg::Choice(line)), "{scale} %, row {y}");
            }
        }
    }
}
