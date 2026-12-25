//! What the user can do with windows, keys and pointer, step by step.

mod common;

use common::Stage;
use synordel_compositor::desktop::{Desktop, Format, Owner, Snap, Source};
use synordel_contracts::common::Size;
use synordel_contracts::compositor::SurfaceRole;
use synordel_contracts::compositor::shell_control::{Edge, Layer, ShellError};
use synordel_contracts::compositor::surface::{PointerEvent, PointerKind, SurfaceError};
use synordel_gfx::Rect;
use synordel_keymap::usage::*;

const A: u16 = 0x04;
const C: u16 = 0x06;
const V: u16 = 0x19;
/// Z on a German keyboard
const Z: u16 = 0x1C;
const MENU: u16 = 0x65;

/// Work area of `Stage::with_shell`.
const AREA: Rect = Rect::new(56, 36, 944, 664);

#[test]
fn a_window_appears_with_its_picture() {
    let mut stage = Stage::with_shell();
    let options = synordel_contracts::compositor::compositor::Options {
        title: "Notiz".into(),
        size: Size {
            width: 400,
            height: 300,
        },
        ..Default::default()
    };
    let id = stage
        .act(|desktop| desktop.create_window(Stage::owner(2), options))
        .unwrap();
    stage.admit(id);
    stage.settle();
    assert!(stage.desktop.windows().is_empty());
    let state = stage.clients[&id].state.clone().unwrap();
    assert_eq!((state.size.width, state.size.height), (400, 300));
    assert!(!state.focused && !state.maximized);
    stage.draw(id);
    stage.settle();
    assert_eq!(stage.focused(), Some(id));
    let frame = stage.frame_of(id);
    assert_eq!((frame.w, frame.h), (402, 337));
    assert!(AREA.contains_rect(&frame));
    // In the middle of the work area
    assert_eq!(frame.x - AREA.x, AREA.right() - frame.right());
    stage.check("a window");
}

/// After a restart of the compositor the components come back in any order;
/// the window of the user is in front in each.
#[test]
fn windows_return_behind_the_one_in_front() {
    use synordel_contracts::compositor::Returns::{Behind, InFront};
    for order in [
        [InFront, Behind, Behind],
        [Behind, InFront, Behind],
        [Behind, Behind, InFront],
    ] {
        let mut stage = Stage::with_shell();
        let mut front = None;
        for returns in order {
            let options = synordel_contracts::compositor::compositor::Options {
                size: Size {
                    width: 400,
                    height: 300,
                },
                returns,
                ..Default::default()
            };
            let id = stage
                .act(|desktop| desktop.create_window(Stage::owner(2), options))
                .unwrap();
            stage.admit(id);
            stage.draw(id);
            stage.settle();
            if returns == InFront {
                front = Some(id);
            }
        }
        assert_eq!(stage.focused(), front, "{order:?}");
        let windows = stage.desktop.windows();
        assert_eq!(windows.len(), 3);
        assert!(windows[0].focused && windows[0].id == front.unwrap().into());
        stage.check("windows are back");
        // A new one comes to the front as always.
        let new = stage.window("Neu", 300, 200);
        assert_eq!(stage.focused(), Some(new));
    }
}

#[test]
fn new_windows_do_not_hide_title_bars() {
    let mut stage = Stage::with_shell();
    let mut frames: Vec<Rect> = Vec::new();
    for index in 0..8 {
        let id = stage.window("Fenster", 300 + index * 20, 200 + index * 10);
        let frame = stage.frame_of(id);
        assert!(AREA.contains_rect(&frame));
        for other in &frames {
            let near = (other.x - frame.x).abs() < 32 && (other.y - frame.y).abs() < 32;
            assert!(!near, "{frame:?} covers {other:?}");
        }
        frames.push(frame);
    }
}

#[test]
fn a_dialog_is_above_its_window_and_keeps_its_size() {
    let mut stage = Stage::with_shell();
    let window = stage.window("Fenster", 300, 200);
    stage.drag((500, 270), (300, 170));
    let around = stage.frame_of(window);
    let dialog = stage.window_of(2, "Frage", 220, 80, SurfaceRole::Dialog);
    let frame = stage.frame_of(dialog);
    assert!((frame.x + frame.w / 2 - around.x - around.w / 2).abs() <= 1);
    // Neither edges nor a double click change it.
    let corner = (frame.right() - 1, frame.bottom() - 1);
    stage.drag(corner, (corner.0 + 50, corner.1 + 50));
    stage.click(frame.x + 60, frame.y + 10);
    stage.click(frame.x + 60, frame.y + 10);
    stage.settle();
    assert_eq!(stage.frame_of(dialog), frame);
    // It can be moved, but not to a half.
    stage.drag((frame.x + 60, frame.y + 10), (57, 300));
    let moved = stage.frame_of(dialog);
    assert_eq!((moved.w, moved.h), (frame.w, frame.h));
    stage.check("dialog");
}

#[test]
fn keys_go_to_the_window_with_the_focus() {
    let mut stage = Stage::with_shell();
    let first = stage.window("Eins", 300, 200);
    let second = stage.window("Zwei", 300, 200);
    assert_eq!(stage.focused(), Some(second));
    stage.chord(&[A]);
    let frame = stage.frame_of(first);
    // Visible beside the second window
    stage.click(frame.x + 5, frame.y + 60);
    assert_eq!(stage.focused(), Some(first));
    stage.chord(&[LEFT_SHIFT, A]);
    stage.chord(&[LEFT_CONTROL, Z]);
    assert_eq!(stage.typed(second), "a");
    assert_eq!(stage.typed(first), "Az");
    assert_eq!(stage.desktop.windows()[0].id, u64::from(first));
    // The background gives nobody the keys of a window.
    stage.click(70, 690);
    assert_eq!(stage.desktop.active(), None);
    stage.chord(&[A]);
    assert_eq!(stage.typed(first) + &stage.typed(second), "");
}

#[test]
fn modifiers_are_known_after_a_change_of_the_focus() {
    let mut stage = Stage::with_shell();
    let first = stage.window("Eins", 300, 200);
    let second = stage.window("Zwei", 300, 200);
    stage.clients.get_mut(&first).unwrap().keys.clear();
    stage.key(LEFT_CONTROL, true);
    let frame = stage.frame_of(first);
    stage.press(frame.x + 5, frame.y + 60);
    // The old window sees Ctrl released, the new one pressed, before the
    // click: that makes it a Ctrl+click.
    let old = stage.clients[&second].keys.last().unwrap();
    assert!(old.usage == LEFT_CONTROL && !old.down);
    let new = stage.clients[&first].keys.last().unwrap();
    assert!(new.usage == LEFT_CONTROL && new.down && new.control);
    stage.release();
    stage.key(LEFT_CONTROL, false);
    let new = stage.clients[&first].keys.last().unwrap();
    assert!(new.usage == LEFT_CONTROL && !new.down);
}

#[test]
fn keys_repeat() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    stage.key(A, true);
    stage.wait(399);
    assert_eq!(stage.typed(id), "a");
    stage.wait(1);
    assert_eq!(stage.typed(id), "a");
    stage.wait(1000);
    assert_eq!(stage.typed(id).len(), 30);
    stage.key(A, false);
    stage.wait(1000);
    assert_eq!(stage.typed(id), "");
    // A modifier does not repeat, another key takes over.
    stage.key(LEFT_SHIFT, true);
    stage.key(A, true);
    stage.key(C, true);
    stage.wait(500);
    assert_eq!(stage.typed(id), "ACCCCC");
    // Another window does not get the rest.
    stage.window("Neu", 200, 100);
    let new = stage.focused().unwrap();
    stage.wait(1000);
    assert_eq!(stage.typed(id) + &stage.typed(new), "");
}

#[test]
fn a_floor_keeps_late_releases_from_repeating() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    stage.desktop.set_key_repeat_floor(10_000);
    // Whatever the user chooses afterwards.
    stage
        .act(|desktop| desktop.set_key_repeat(250, 10))
        .unwrap();
    stage.key(A, true);
    stage.wait(9_999);
    assert_eq!(stage.typed(id), "a");
    stage.wait(501);
    assert_eq!(stage.typed(id), "aaaaaa");
    stage.key(A, false);
}

#[test]
fn windows_move() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let before = stage.frame_of(id);
    let title = (before.x + 100, before.y + 15);
    // A click that shakes does not move it.
    stage.drag(title, (title.0 + 3, title.1 + 2));
    assert_eq!(stage.frame_of(id), before);
    stage.wait(1000);
    stage.drag(title, (title.0 - 120, title.1 + 90));
    assert_eq!(stage.frame_of(id), before.translate(-120, 90));
    stage.check("moved");
    // The title bar stays within reach.
    let frame = stage.frame_of(id);
    stage.drag((frame.x + 100, frame.y + 15), (500, 699));
    let frame = stage.frame_of(id);
    assert!(frame.y <= AREA.bottom() - 36, "{frame:?}");
    // Nothing of that reached the component.
    let kinds: Vec<PointerKind> = stage.clients[&id].pointer.iter().map(|e| e.kind).collect();
    assert!(!kinds.contains(&PointerKind::Down), "{kinds:?}");
}

#[test]
fn windows_resize_at_every_edge() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 400, 300);
    let start = stage.frame_of(id);
    let (left, top) = (start.x, start.y);
    let (right, bottom) = (start.right() - 1, start.bottom() - 1);
    let (x, y) = (left + 200, top + 150);
    for (from, change) in [
        ((right, y), Rect::new(0, 0, 40, 0)),
        ((x, bottom), Rect::new(0, 0, 0, 40)),
        ((left, y), Rect::new(40, 0, -40, 0)),
        ((x, top), Rect::new(0, 40, 0, -40)),
        ((right, bottom), Rect::new(0, 0, 40, 40)),
        ((left, top + 13), Rect::new(40, 40, -40, -40)),
        // Outside of the frame the edge can be taken, too.
        ((right + 5, y), Rect::new(0, 0, 40, 0)),
    ] {
        stage.drag(from, (from.0 + 40, from.1 + 40));
        let expected = Rect::new(
            start.x + change.x,
            start.y + change.y,
            start.w + change.w,
            start.h + change.h,
        );
        assert_eq!(stage.frame_of(id), expected, "from {from:?}");
        stage.check("resized");
        let size = stage.clients[&id].state.as_ref().unwrap().size;
        assert_eq!(
            (size.width as i32, size.height as i32),
            (expected.w - 2, expected.h - 37)
        );
        // Back again
        let to = (from.0 + 40, from.1 + 40);
        stage.drag(to, from);
        assert_eq!(stage.frame_of(id), start);
    }
}

#[test]
fn a_window_does_not_become_too_small() {
    let mut stage = Stage::with_shell();
    let options = synordel_contracts::compositor::compositor::Options {
        title: "Fenster".into(),
        size: Size {
            width: 500,
            height: 300,
        },
        min_size: Size {
            width: 320,
            height: 180,
        },
        ..Default::default()
    };
    let id = stage
        .act(|desktop| desktop.create_window(Stage::owner(2), options))
        .unwrap();
    stage.admit(id);
    stage.draw(id);
    stage.settle();
    let frame = stage.frame_of(id);
    stage.drag((frame.x, frame.y + 13), (999, 699));
    let small = stage.frame_of(id);
    assert_eq!((small.w, small.h), (322, 217));
    // The opposite corner has not moved.
    assert_eq!(
        (small.right(), small.bottom()),
        (frame.right(), frame.bottom())
    );
}

#[test]
fn a_window_waits_for_the_new_size_but_not_for_ever() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    stage.obedient = false;
    let before = stage.frame_of(id);
    let whole = stage.whole();
    stage
        .act(|desktop| desktop.maximize(u64::from(id), true))
        .unwrap();
    stage.frame();
    // The component knows, the picture is still the old one.
    let state = stage.clients[&id].state.clone().unwrap();
    assert!(state.maximized && state.size.width == AREA.w as u32);
    assert!(stage.screen == whole, "a gap is visible");
    stage.draw(id);
    stage.frame();
    assert_ne!(stage.screen, whole);
    stage.check("the new size");

    stage
        .act(|desktop| desktop.maximize(u64::from(id), false))
        .unwrap();
    stage.wait(99);
    stage.frame();
    let maximized = stage.screen.clone();
    stage.wait(2);
    stage.frame();
    assert_ne!(stage.screen, maximized);
    assert_eq!(stage.frame_of(id), before);
    stage.check("without the component");
}

#[test]
fn halves_and_quarters() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let free = stage.frame_of(id);
    let half = |snap: Snap| snap.frame(AREA);
    for (target, expected) in [
        ((0, 300), half(Snap::Left)),
        ((999, 300), half(Snap::Right)),
        ((58, 40), half(Snap::TopLeft)),
        ((999, 20), half(Snap::TopRight)),
        ((10, 699), half(Snap::BottomLeft)),
        ((999, 699), half(Snap::BottomRight)),
        ((500, 0), AREA),
    ] {
        let title = (free.x + 100, free.y + 15);
        stage.wait(1000);
        stage.press(title.0, title.1);
        stage.point(title.0, title.1 + 10);
        stage.point(target.0, target.1);
        stage.settle();
        stage.check("preview");
        // Only when it is dropped
        assert_ne!(stage.frame_of(id), expected);
        stage.release();
        stage.settle();
        assert_eq!(stage.frame_of(id), expected, "{target:?}");
        assert_eq!(stage.window_info(id).maximized, expected == AREA);
        stage.check("snapped");
        // Back to where it was
        stage
            .act(|desktop| desktop.maximize(u64::from(id), false))
            .unwrap();
        stage.settle();
        assert_eq!(stage.frame_of(id), free);
    }
}

#[test]
fn a_maximised_window_gets_its_size_back_when_it_is_dragged() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let free = stage.frame_of(id);
    let title = (free.x + 100, free.y + 15);
    stage.click(title.0, title.1);
    stage.click(title.0, title.1);
    stage.settle();
    assert_eq!(stage.frame_of(id), AREA);
    assert_eq!(
        stage.clients[&id].state.as_ref().unwrap().size,
        Size {
            width: AREA.w as u32,
            height: AREA.h as u32 - 36
        }
    );
    // Three quarters of its width stay to the left of the pointer.
    let grip = AREA.x + AREA.w * 3 / 4;
    stage.wait(1000);
    stage.drag((grip, 50), (grip - 100, 300));
    let frame = stage.frame_of(id);
    assert_eq!((frame.w, frame.h), (free.w, free.h));
    let share = (grip - 100 - frame.x) * 100 / frame.w;
    assert!((73..=76).contains(&share), "{share}");
    assert_eq!(frame.y, 300 - 14);
}

#[test]
fn placing_with_the_keyboard() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let free = stage.frame_of(id);
    for modifiers in [&[LEFT_CONTROL, LEFT_ALT][..], &[LEFT_SUPER]] {
        let go = |stage: &mut Stage, key: u16| {
            let mut keys = modifiers.to_vec();
            keys.push(key);
            stage.chord(&keys);
            stage.settle();
        };
        go(&mut stage, LEFT);
        assert_eq!(stage.frame_of(id), Snap::Left.frame(AREA));
        go(&mut stage, UP);
        assert_eq!(stage.frame_of(id), Snap::TopLeft.frame(AREA));
        go(&mut stage, UP);
        assert_eq!(stage.frame_of(id), AREA);
        go(&mut stage, DOWN);
        assert_eq!(stage.frame_of(id), free);
        go(&mut stage, DOWN);
        assert!(stage.window_info(id).minimized);
        assert_eq!(stage.desktop.active(), None);
        stage.act(|desktop| desktop.activate(id.into())).unwrap();
        stage.settle();
    }
    assert!(stage.typed(id).is_empty());
    assert!(stage.shortcuts.is_empty(), "{:?}", stage.shortcuts);

    // Alt+F7 moves, Alt+F8 resizes; Escape takes it back.
    stage.chord(&[LEFT_ALT, F7]);
    stage.chord(&[RIGHT]);
    stage.chord(&[LEFT_CONTROL, DOWN]);
    stage.settle();
    assert_eq!(stage.frame_of(id), free.translate(16, 1));
    stage.chord(&[ENTER]);
    stage.chord(&[LEFT_ALT, F8]);
    stage.chord(&[RIGHT]);
    stage.settle();
    assert_eq!(stage.frame_of(id).w, free.w + 16);
    stage.chord(&[ESCAPE]);
    stage.settle();
    assert_eq!(stage.frame_of(id), free.translate(16, 1));
    stage.chord(&[A]);
    assert_eq!(stage.typed(id), "a");
}

#[test]
fn next_window_and_overview() {
    let mut stage = Stage::with_shell();
    let ids: Vec<u32> = (0..3).map(|_| stage.window("Fenster", 200, 100)).collect();
    // A short press changes between the two last ones.
    stage.chord(&[LEFT_CONTROL, TAB]);
    assert_eq!(stage.focused(), Some(ids[1]));
    stage.chord(&[LEFT_CONTROL, TAB]);
    assert_eq!(stage.focused(), Some(ids[2]));
    // Twice with Ctrl held: one further.
    stage.key(LEFT_CONTROL, true);
    stage.chord(&[TAB]);
    stage.chord(&[TAB]);
    assert_eq!(stage.focused(), Some(ids[0]));
    stage.key(LEFT_CONTROL, false);
    // The others have kept their order.
    let order: Vec<u64> = stage.desktop.windows().iter().map(|w| w.id).collect();
    assert_eq!(order, [ids[0], ids[2], ids[1]].map(u64::from));
    stage.chord(&[LEFT_CONTROL, LEFT_SHIFT, TAB]);
    assert_eq!(stage.focused(), Some(ids[1]));
    assert!(stage.shortcuts.is_empty());
    // Held longer: the overview of the shell
    stage.key(LEFT_CONTROL, true);
    stage.key(TAB, true);
    stage.key(TAB, false);
    stage.wait(400);
    assert_eq!(stage.shortcuts, ["overview"]);
    let overlay = stage.layer(Layer::Overlay, Edge::Fill, 0, 0);
    stage
        .act(|desktop| desktop.set_layer_visible(overlay, true))
        .unwrap();
    assert_eq!(stage.focused(), Some(overlay));
    stage.chord(&[TAB]);
    stage.chord(&[LEFT_SHIFT, TAB]);
    stage.key(LEFT_CONTROL, false);
    assert_eq!(
        stage.shortcuts,
        ["overview", "next-window", "previous-window", "overview-end"]
    );
    // The overlay sees that Ctrl is released.
    let last = stage.clients[&overlay].keys.last().unwrap();
    assert!(last.usage == LEFT_CONTROL && !last.down);
}

#[test]
fn shortcuts_of_the_desktop() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    stage.chord(&[LEFT_CONTROL, SPACE]);
    stage.chord(&[LEFT_SUPER]);
    stage.chord(&[LEFT_CONTROL, LEFT_ALT, 0x0F]);
    stage.chord(&[LEFT_SUPER, 0x0F]);
    stage.chord(&[LEFT_CONTROL, LEFT_ALT, 0x20]);
    stage.chord(&[LEFT_CONTROL, LEFT_ALT, PAGE_UP]);
    let expected = [
        "intent",
        "overview",
        "lock",
        "lock",
        "context-3",
        "context-previous",
    ];
    assert_eq!(stage.shortcuts, expected);
    // The component got the modifiers only, all released again.
    let keys = core::mem::take(&mut stage.clients.get_mut(&id).unwrap().keys);
    assert!(keys.iter().all(|event| is_modifier(event.usage)));
    // AltGr belongs to the text, not to shortcuts.
    stage.chord(&[RIGHT_ALT, 0x14]);
    let keys = &stage.clients[&id].keys;
    let at = keys.iter().find(|event| event.text == "@").unwrap();
    assert!(!at.alt && !at.control);
    // Super together with something else is no shortcut.
    stage.shortcuts.clear();
    stage.key(LEFT_SUPER, true);
    stage.chord(&[A]);
    stage.key(LEFT_SUPER, false);
    assert!(stage.shortcuts.is_empty());
}

#[test]
fn an_overlay_gets_what_was_typed_before_it_was_there() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let overlay = stage.layer(Layer::Overlay, Edge::Center, 400, 80);
    assert_eq!(stage.focused(), Some(id));
    stage.chord(&[LEFT_CONTROL, SPACE]);
    stage.chord(&[A]);
    stage
        .act(|desktop| desktop.set_layer_visible(overlay, true))
        .unwrap();
    stage.chord(&[C]);
    assert_eq!(stage.typed(overlay), "ac");
    assert_eq!(stage.typed(id), "");
    // The window stays the active one.
    assert!(stage.window_info(id).focused);
    // A click beside it is a wish to close it, and nothing else.
    let frame = stage.frame_of(id);
    stage.click(frame.x + 10, frame.bottom() - 10);
    assert_eq!(stage.clients[&overlay].close, 1);
    assert!(
        stage.clients[&id]
            .pointer
            .iter()
            .all(|event| event.kind != PointerKind::Down)
    );
    stage
        .act(|desktop| desktop.set_layer_visible(overlay, false))
        .unwrap();
    assert_eq!(stage.focused(), Some(id));

    // A shell that does not react keeps the keys only for a moment.
    stage.chord(&[LEFT_CONTROL, SPACE]);
    stage.chord(&[A]);
    assert_eq!(stage.typed(id), "");
    stage.wait(3000);
    assert_eq!(stage.typed(id), "a");
}

#[test]
fn layers_share_the_screen() {
    let mut stage = Stage::with_shell();
    let area = |stage: &Stage, id| stage.desktop.content(id).unwrap();
    let ids: Vec<u32> = stage.clients.keys().copied().collect();
    assert_eq!(area(&stage, ids[0]), AREA);
    assert_eq!(area(&stage, ids[1]), Rect::new(0, 0, 1000, 36));
    assert_eq!(area(&stage, ids[2]), Rect::new(0, 36, 56, 664));
    // A window that is maximised follows.
    let window = stage.window("Fenster", 300, 200);
    stage
        .act(|desktop| desktop.maximize(window.into(), true))
        .unwrap();
    stage.settle();
    let bottom = stage.layer(Layer::Panel, Edge::Bottom, 0, 20);
    stage.settle();
    assert_eq!(area(&stage, bottom), Rect::new(56, 680, 944, 20));
    assert_eq!(stage.frame_of(window), Rect::new(56, 36, 944, 644));
    stage.remove(bottom);
    stage.settle();
    assert_eq!(stage.frame_of(window), AREA);
    // Twice as much room below as above
    let overlay = stage.layer(Layer::Overlay, Edge::Center, 600, 100);
    assert_eq!(area(&stage, overlay), Rect::new(200, 200, 600, 100));
    let notice = stage.layer(Layer::Notice, Edge::Bottom, 300, 40);
    assert_eq!(area(&stage, notice), Rect::new(378, 644, 300, 40));
    assert_eq!(stage.focused(), Some(window));
    let grow = Size {
        width: 600,
        height: 400,
    };
    stage
        .act(|desktop| desktop.resize_layer(overlay, grow))
        .unwrap();
    assert_eq!(area(&stage, overlay), Rect::new(200, 100, 600, 400));
    let nothing = stage.act(|desktop| desktop.resize_layer(overlay, Size::default()));
    assert_eq!(nothing, Err(ShellError::BadSize));
}

#[test]
fn clicks_and_drags_inside_of_a_surface() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let content = stage.desktop.content(id).unwrap();
    let clicks = |stage: &mut Stage| -> Vec<u32> {
        let events = core::mem::take(&mut stage.clients.get_mut(&id).unwrap().pointer);
        let down = events.into_iter().filter(|e| e.kind == PointerKind::Down);
        down.map(|event| event.clicks).collect()
    };
    let (x, y) = (content.x + 50, content.y + 40);
    for (dx, wait) in [(0, 100), (1, 100), (1, 100), (30, 100), (30, 500), (30, 0)] {
        stage.click(x + dx, y);
        stage.wait(wait);
    }
    assert_eq!(clicks(&mut stage), [1, 2, 3, 1, 2, 1]);

    // Held, the surface gets everything, also from outside.
    stage.press(x, y);
    stage.point(5, 5);
    let last = *stage.clients[&id].pointer.last().unwrap();
    assert_eq!(last.kind, PointerKind::Move);
    assert_eq!((last.x, last.y), (5 - content.x, 5 - content.y));
    stage.release();
    let kinds: Vec<PointerKind> = stage.clients[&id].pointer.iter().map(|e| e.kind).collect();
    assert!(kinds.ends_with(&[PointerKind::Up, PointerKind::Leave]));

    // The wheel goes to what is below the pointer, without the focus.
    let other = stage.window("Zwei", 100, 100);
    stage.act(|desktop| desktop.activate(id.into())).unwrap();
    stage.settle();
    let below = stage.desktop.content(id).unwrap();
    stage.point(below.x + 2, below.y + 2);
    stage.act(|desktop| desktop.wheel(-120, 0));
    let wheel = stage.clients[&id].pointer.last().unwrap();
    assert_eq!((wheel.kind, wheel.wheel_y), (PointerKind::Wheel, -120));
    assert!(stage.clients[&other].pointer.is_empty());
}

#[test]
fn a_mouse_moves_the_pointer() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 600, 400);
    stage.point(500, 300);
    let position = |stage: &Stage| {
        let event = stage.clients[&id].pointer.last().unwrap();
        let content = stage.desktop.content(id).unwrap();
        (event.x + content.x, event.y + content.y)
    };
    // Slow movements are exact, fast ones go further.
    for _ in 0..10 {
        stage.act(|desktop| desktop.pointer_relative(1, -2));
    }
    assert_eq!(position(&stage), (510, 280));
    stage.act(|desktop| desktop.pointer_relative(40, 0));
    assert!(position(&stage).0 > 560);
    stage.act(|desktop| desktop.pointer_relative(i32::MIN, i32::MAX));
    stage.settle();
    stage.check("in the corner");
}

/// The chooser gets the keys that choose, the window all others; only the
/// window that is being typed in can have one.
#[test]
fn a_chooser_takes_the_keys_that_choose() {
    let mut stage = Stage::with_shell();
    let id = stage.window("note", 600, 400);
    let trusted = Owner {
        component: "links".into(),
        instance: 1,
        connection: 99,
    };
    let anchor = Rect::new(20, 30, 1, 20);
    let size = Size {
        width: 200,
        height: 100,
    };
    let create = |stage: &mut Stage, component: &str, instance| {
        stage
            .desktop
            .create_chooser(trusted.clone(), component, instance, anchor, size)
    };
    assert_eq!(create(&mut stage, "shell", 2), None);
    assert_eq!(create(&mut stage, "component-2", 3), None);
    let chooser = create(&mut stage, "component-2", 2).unwrap();
    stage.admit(chooser);

    // Without a picture it gets nothing: nobody has seen it yet.
    press(&mut stage, ENTER);
    assert_eq!(keys_of(&stage, chooser), 0);
    let before = keys_of(&stage, id);
    stage.draw(chooser);
    for key in [DOWN, UP, ENTER, ESCAPE] {
        press(&mut stage, key);
    }
    assert_eq!(keys_of(&stage, chooser), 4);
    assert_eq!(keys_of(&stage, id), before);
    press(&mut stage, LEFT);
    assert_eq!(keys_of(&stage, id), before + 1);
    assert_eq!(keys_of(&stage, chooser), 4);

    // Another window: the chooser is asked to close, a new one is refused.
    let other = stage.window_of(3, "other", 300, 200, SurfaceRole::Window);
    assert_eq!(stage.clients[&chooser].close, 1);
    assert_eq!(create(&mut stage, "component-2", 2), None);
    press(&mut stage, ENTER);
    assert_eq!(keys_of(&stage, chooser), 4);
    assert!(keys_of(&stage, other) > 0);
}

fn keys_of(stage: &Stage, id: u32) -> usize {
    let keys = stage.clients[&id].keys.iter();
    keys.filter(|key| key.down).count()
}

fn press(stage: &mut Stage, usage: u16) {
    stage.act(|desktop| {
        desktop.key(usage, true);
        desktop.key(usage, false);
    });
}

#[test]
fn popups() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let content = stage.desktop.content(id).unwrap();
    let anchor = Rect::new(10, 10, 80, 20);
    let popup = stage.popup(id, anchor, 120, 150).unwrap();
    let place = stage.desktop.content(popup).unwrap();
    assert_eq!(place, Rect::new(content.x + 10, content.y + 30, 120, 150));
    // It moves with its window and does not take the keyboard.
    assert_eq!(stage.focused(), Some(id));
    let frame = stage.frame_of(id);
    stage.drag((frame.x + 100, frame.y + 10), (frame.x + 100, 660));
    let content = stage.desktop.content(id).unwrap();
    assert_eq!(stage.desktop.content(popup).unwrap().y, content.y + 30);
    stage.check("popup");
    assert_eq!(stage.clients[&popup].close, 1, "a click in the title bar");
    // Without room below it is above.
    let anchor = Rect::new(-500, 10, 2000, 20);
    let second = stage.popup(id, anchor, 120, 150).unwrap();
    let place = stage.desktop.content(second).unwrap();
    assert_eq!(place.bottom(), content.y + 10);
    assert_eq!(place.x, 0);
    // A popup of a popup; a click in it closes no parent.
    let third = stage
        .popup(second, Rect::new(0, 0, 10, 10), 40, 40)
        .unwrap();
    let place = stage.desktop.content(third).unwrap();
    stage.click(place.x + 5, place.y + 5);
    assert_eq!(stage.clients[&second].close, 0);
    assert_eq!(stage.clients[&third].close, 0);
    // They end together with the window.
    stage.remove(id);
    assert_eq!(stage.gone.len(), 3);
    stage.settle();
    stage.check("all gone");
}

#[test]
fn the_clipboard_needs_the_user() {
    let mut stage = Stage::with_shell();
    let first = stage.window_of(2, "Eins", 300, 200, SurfaceRole::Window);
    let second = stage.window_of(3, "Zwei", 300, 200, SurfaceRole::Window);
    let copy = |stage: &mut Stage, id, text: &str| stage.act(|d| d.copy(id, text.into()));
    let paste = |stage: &mut Stage, id| {
        let text = stage.act(|desktop| desktop.paste(id));
        text.map(|text| text.to_string())
    };
    // Nothing without a key or click in the own window
    assert!(!copy(&mut stage, second, "heimlich"));
    stage.chord(&[LEFT_CONTROL, C]);
    assert!(!copy(&mut stage, first, "heimlich"));
    assert!(copy(&mut stage, second, "Text"));
    // Typing does not open the clipboard.
    stage.chord(&[A]);
    assert_eq!(paste(&mut stage, second), None);
    stage.chord(&[LEFT_CONTROL, V]);
    assert_eq!(paste(&mut stage, first), None);
    assert_eq!(paste(&mut stage, second).as_deref(), Some("Text"));
    // Once for each time
    assert_eq!(paste(&mut stage, second), None);
    // Nobody has chosen this window yet: that may be the end of a word meant
    // for the first one.
    for key in [SPACE, ENTER] {
        stage.chord(&[key]);
        assert_eq!(paste(&mut stage, second), None);
    }
    stage.chord(&[MENU]);
    stage.chord(&[ENTER]);
    assert!(paste(&mut stage, second).is_some());
    for keys in [&[LEFT_SHIFT, INSERT][..], &[ENTER], &[LEFT_CONTROL, V]] {
        stage.chord(keys);
        assert!(paste(&mut stage, second).is_some());
    }
    // And only for a moment
    stage.chord(&[LEFT_CONTROL, V]);
    stage.wait(2001);
    assert_eq!(paste(&mut stage, second), None);
    // A click, for example on an entry of a menu
    let content = stage.desktop.content(second).unwrap();
    stage.click(content.x + 9, content.y + 9);
    assert!(paste(&mut stage, second).is_some());
}

#[test]
fn a_new_window_does_not_take_the_words_of_the_user() {
    let mut stage = Stage::with_shell();
    let window = |stage: &mut Stage, connection| {
        stage.window_of(connection, "Neu", 300, 200, SurfaceRole::Window)
    };
    let note = window(&mut stage, 2);
    assert_eq!(stage.focused(), Some(note));
    stage.chord(&[A]);
    let background = window(&mut stage, 3);
    assert_eq!(stage.focused(), Some(note));
    // Directly below the one in front.
    let listed =
        |stage: &Stage| -> Vec<u64> { stage.desktop.windows().iter().map(|w| w.id).collect() };
    assert_eq!(listed(&stage), [note, background].map(u64::from));
    stage.check("a window below");
    // Its own windows are what the user waits for.
    let question = window(&mut stage, 2);
    assert_eq!(stage.focused(), Some(question));
    // After a pause, or after Enter, it was probably asked for.
    stage.chord(&[A]);
    stage.wait(1001);
    let asked = window(&mut stage, 4);
    assert_eq!(stage.focused(), Some(asked));
    stage.chord(&[A]);
    stage.chord(&[ENTER]);
    let started = window(&mut stage, 5);
    assert_eq!(stage.focused(), Some(started));
    // So was one after a click, on the bar for example.
    stage.chord(&[A]);
    stage.click(500, 10);
    let clicked = window(&mut stage, 6);
    assert_eq!(stage.focused(), Some(clicked));
}

/// Space on a button is no text: what it opens comes to the front.
#[test]
fn a_window_opened_with_space_comes_to_the_front() {
    let mut stage = Stage::with_shell();
    let window = |stage: &mut Stage, connection| {
        stage.window_of(connection, "Neu", 300, 200, SurfaceRole::Window)
    };
    window(&mut stage, 2);
    stage.chord(&[A]);
    stage.chord(&[TAB]);
    stage.chord(&[SPACE]);
    let opened = window(&mut stage, 3);
    assert_eq!(stage.focused(), Some(opened));
    // Between two words it is.
    stage.chord(&[A]);
    stage.chord(&[SPACE]);
    window(&mut stage, 4);
    assert_eq!(stage.focused(), Some(opened));
}

/// The compositor has restarted while the user was typing. The first window
/// that is back gets some of the keys.
#[test]
fn typing_goes_on_in_the_window_that_returns_in_front() {
    use synordel_contracts::compositor::Returns::{Behind, InFront};
    let mut stage = Stage::with_shell();
    let back = |stage: &mut Stage, connection, returns| {
        let options = synordel_contracts::compositor::compositor::Options {
            size: Size {
                width: 300,
                height: 200,
            },
            returns,
            ..Default::default()
        };
        let owner = Stage::owner(connection);
        let id = stage.act(|d| d.create_window(owner, options)).unwrap();
        stage.admit(id);
        stage.draw(id);
        stage.settle();
        stage.chord(&[A]);
        id
    };
    let first = back(&mut stage, 2, Behind);
    let front = back(&mut stage, 3, InFront);
    assert_eq!(stage.focused(), Some(front));
    let last = back(&mut stage, 4, Behind);
    assert_eq!(stage.focused(), Some(front));
    let listed: Vec<u64> = stage.desktop.windows().iter().map(|w| w.id).collect();
    assert_eq!(listed, [front, first, last].map(u64::from));
    // Later nobody returns.
    stage.wait(10_000);
    stage.chord(&[A]);
    back(&mut stage, 5, InFront);
    assert_eq!(stage.focused(), Some(front));
}

#[test]
fn a_component_that_does_not_answer() {
    let mut stage = Stage::with_shell();
    let good = stage.window("Gut", 300, 200);
    let bad = stage.window("Schlecht", 300, 200);
    let close = |stage: &mut Stage, id| {
        let frame = stage.frame_of(id);
        stage.click(frame.right() - 18, frame.y + 18);
    };
    close(&mut stage, bad);
    assert_eq!(stage.clients[&bad].close, 1);
    stage.wait(4999);
    assert!(stage.window_info(bad).responding);
    stage.wait(1);
    assert!(!stage.window_info(bad).responding);
    assert_eq!(stage.unresponsive, [bad]);
    stage.settle();
    stage.check("a silent window");
    // It lives after all.
    stage.change(bad, Rect::new(0, 0, 10, 10), 0xffff_ffff);
    assert!(stage.window_info(bad).responding);
    // Asked again it is silent for good: the next click ends it.
    close(&mut stage, bad);
    stage.wait(6000);
    close(&mut stage, bad);
    assert_eq!(stage.gone, [bad]);
    assert_eq!(stage.focused(), Some(good));
    // Alt+F4 asks as well.
    stage.chord(&[LEFT_ALT, F4]);
    assert_eq!(stage.clients[&good].close, 1);
    // Messages that do not arrive say the same at once.
    stage.act(|desktop| desktop.is_deaf(good));
    assert!(!stage.window_info(good).responding);
    // It learns its state as soon as it listens again.
    let state = stage.clients.get_mut(&good).unwrap().state.take();
    stage.frame();
    assert_eq!(stage.clients[&good].state, state);
}

#[test]
fn title_bar_buttons() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let frame = stage.frame_of(id);
    let button = |index: i32| (frame.right() - 18 - 36 * index, frame.y + 18);
    // Released beside it nothing happens.
    let (x, y) = button(0);
    stage.press(x, y);
    stage.point(x, y + 60);
    stage.release();
    assert_eq!(stage.clients[&id].close, 0);
    let (x, y) = button(1);
    stage.click(x, y);
    stage.settle();
    assert_eq!(stage.frame_of(id), AREA);
    stage.click(AREA.right() - 54, AREA.y + 18);
    stage.settle();
    assert_eq!(stage.frame_of(id), frame);
    let (x, y) = button(2);
    stage.click(x, y);
    stage.settle();
    assert!(stage.window_info(id).minimized);
    stage.check("minimised");
}

#[test]
fn contexts() {
    let mut stage = Stage::with_shell();
    let first = stage.window("Eins", 300, 200);
    stage.act(|desktop| desktop.set_context(5));
    stage.settle();
    assert_eq!(stage.desktop.active(), None);
    let second = stage.window("Zwei", 300, 200);
    assert_eq!(stage.window_info(second).context, 5);
    assert_eq!(stage.focused(), Some(second));
    stage.check("another context");
    // Choosing a window leads to its context.
    stage.act(|desktop| desktop.activate(first.into())).unwrap();
    stage.settle();
    assert_eq!(stage.focused(), Some(first));
    assert!(!stage.desktop.is_shown(second));
    stage
        .act(|desktop| desktop.move_to_context(second.into(), 0))
        .unwrap();
    assert!(stage.desktop.is_shown(second));
    let unknown = stage.act(|desktop| desktop.activate(9999));
    assert_eq!(unknown, Err(ShellError::NoSuchWindow));
    let huge = stage.act(|desktop| desktop.activate(u64::MAX));
    assert_eq!(huge, Err(ShellError::NoSuchWindow));
}

#[test]
fn scale_and_display() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let before = stage.frame_of(id);
    stage.act(|desktop| desktop.set_scale(200)).unwrap();
    stage.settle();
    let state = stage.clients[&id].state.clone().unwrap();
    assert_eq!(state.scale, 200);
    assert_eq!((state.size.width, state.size.height), (600, 400));
    stage.check("200 %");
    stage.act(|desktop| desktop.set_scale(100)).unwrap();
    stage.settle();
    let after = stage.frame_of(id);
    assert!((after.w - before.w).abs() <= 1 && (after.h - before.h).abs() <= 1);
    // One that has no room any more is fitted, and comes back as it was.
    let large = stage.window("Groß", 700, 500);
    let before = stage.frame_of(large);
    stage.act(|desktop| desktop.set_scale(200)).unwrap();
    stage.settle();
    let area = Rect::new(112, 72, 1000 - 112, 700 - 72);
    assert!(
        area.contains_rect(&stage.frame_of(large)),
        "{:?}",
        stage.frame_of(large)
    );
    stage.act(|desktop| desktop.set_scale(150)).unwrap();
    stage.settle();
    stage.act(|desktop| desktop.set_scale(100)).unwrap();
    stage.settle();
    assert_eq!(stage.frame_of(large), before);
    stage.remove(large);
    for percent in [0, 99, 301, u32::MAX] {
        let refused = stage.act(|desktop| desktop.set_scale(percent));
        assert_eq!(refused, Err(ShellError::BadSize));
    }
    // A smaller display
    stage.size = (640, 400);
    stage.screen = vec![0; 640 * 400];
    stage.act(|desktop| desktop.resize(640, 400));
    stage.settle();
    stage.check("a smaller display");
    let area = Rect::new(56, 36, 584, 364);
    assert!(area.contains_rect(&stage.frame_of(id)) || stage.frame_of(id).x < 640);
}

#[test]
fn a_smaller_display_keeps_windows_in_reach_and_a_larger_one_gives_back_their_places() {
    let mut stage = Stage::with_shell();
    let resize = |stage: &mut Stage, width: u32, height: u32| {
        stage.size = (width, height);
        stage.screen = vec![0; (width * height) as usize];
        stage.act(|desktop| desktop.resize(width, height));
        stage.settle();
    };
    let start = stage.size;
    let free = stage.window("Frei", 300, 200);
    let full = stage.window("Voll", 300, 200);
    let dialog = stage.window_of(3, "Frage", 200, 120, SurfaceRole::Dialog);
    // At the lower right, where a smaller display ends first.
    let from = stage.frame_of(free);
    stage.drag((from.x + 20, from.y + 10), (from.x + 520, from.y + 340));
    stage.settle();
    stage
        .act(|desktop| desktop.maximize(full.into(), true))
        .unwrap();
    stage.settle();
    let before = [free, full, dialog].map(|id| stage.frame_of(id));

    for _ in 0..2 {
        resize(&mut stage, 640, 480);
        stage.check("a smaller display");
        let screen = Rect::new(0, 0, 640, 480);
        for id in [free, full, dialog] {
            let frame = stage.frame_of(id);
            let title = Rect::new(frame.x, frame.y, frame.w, 8);
            assert!(!title.intersect(&screen).is_empty(), "{frame:?}");
            assert!(frame.w <= 640 && frame.h <= 480, "{frame:?}");
        }
        resize(&mut stage, start.0, start.1);
        stage.check("the former size");
        assert_eq!([free, full, dialog].map(|id| stage.frame_of(id)), before);
    }
    // What the user moves meanwhile is where it belongs now.
    resize(&mut stage, 640, 480);
    stage
        .act(|desktop| desktop.maximize(full.into(), false))
        .unwrap();
    stage.settle();
    let from = stage.frame_of(free);
    stage.drag((from.x + 20, from.y + 10), (from.x - 40, from.y - 30));
    stage.settle();
    let moved = stage.frame_of(free);
    resize(&mut stage, start.0, start.1);
    assert_eq!(
        (stage.frame_of(free).x, stage.frame_of(free).y),
        (moved.x, moved.y)
    );
}

struct Nothing;

impl Source for Nothing {
    fn read(&self, _: usize, _: &mut [u32]) -> bool {
        false
    }
}

struct Plain;

impl Source for Plain {
    fn read(&self, _: usize, buffer: &mut [u32]) -> bool {
        buffer.fill(0xff40_4040);
        true
    }
}

#[test]
fn components_cannot_take_everything() {
    let mut stage = Stage::with_shell();
    let id = stage.window("Fenster", 300, 200);
    let format = Format {
        width: 300,
        height: 200,
        stride: 1200,
    };
    let commit = |desktop: &mut Desktop, format| desktop.commit(id, &Plain, format, [].into_iter());
    assert_eq!(stage.act(|d| commit(d, format)), Ok(()));
    for wrong in [
        Format {
            width: 1001,
            stride: 4004,
            ..format
        },
        Format {
            height: 701,
            ..format
        },
        Format {
            stride: 1196,
            ..format
        },
        Format { width: 0, ..format },
    ] {
        let result = stage.act(|desktop| commit(desktop, wrong));
        assert_eq!(result, Err(SurfaceError::BadBuffer), "{wrong:?}");
    }
    // Memory that is gone
    let everything = [Rect::new(0, 0, 300, 200)];
    let result = stage.act(|d| d.commit(id, &Nothing, format, everything.into_iter()));
    assert_eq!(result, Err(SurfaceError::BadBuffer));
    stage.settle();
    stage.check("after errors");

    // Windows without number, but only so many for one connection
    let options = || synordel_contracts::compositor::compositor::Options {
        size: Size {
            width: 1000,
            height: 700,
        },
        ..Default::default()
    };
    let mut made = 0;
    while let Ok(id) = stage.act(|d| d.create_window(Stage::owner(7), options())) {
        stage.admit(id);
        made += 1;
        assert!(made < 1000);
    }
    assert!(made >= 32);
    // Somebody else still gets one.
    let other = stage.act(|desktop| desktop.create_window(Stage::owner(8), options()));
    assert!(other.is_ok());
    let nonsense = synordel_contracts::compositor::compositor::Options {
        role: SurfaceRole::Popup,
        ..options()
    };
    assert!(
        stage
            .act(|d| d.create_window(Stage::owner(8), nonsense))
            .is_err()
    );
}

#[test]
fn the_list_of_windows_fits_into_a_message() {
    let mut stage = Stage::with_shell();
    let mut last = 0;
    for number in 0..500 {
        let options = synordel_contracts::compositor::compositor::Options {
            title: "\u{1f600}".repeat(20_000),
            size: Size {
                width: 1,
                height: 1,
            },
            icon: "x".repeat(60_000),
            ..Default::default()
        };
        let owner = Stage::owner(2 + number / 60);
        last = stage.act(|d| d.create_window(owner, options)).unwrap();
        let object = |d: &mut Desktop| d.set_object(last, None, &"y".repeat(60_000));
        stage.act(object);
        stage.admit(last);
        stage.draw_size(last, 1, 1);
    }
    let windows = stage.desktop.windows();
    assert_eq!(windows[0].id, u64::from(last));
    // Numbers, lengths and flags of a window need about 80 bytes.
    let bytes = windows.iter().map(|window| {
        assert!(window.icon.is_empty() && !window.title.is_empty());
        window.title.len() + window.component.len() + 100
    });
    let bytes: usize = bytes.sum();
    assert!(bytes < 64 << 10, "{bytes}");
    // A window as usual keeps all of it.
    let mut stage = Stage::with_shell();
    let id = stage.window("Ein langer Titel", 300, 200);
    let info = stage.window_info(id);
    assert_eq!((&*info.title, &*info.icon), ("Ein langer Titel", "note"));
}

#[test]
fn the_desktop_appears_as_a_whole() {
    let mut stage = Stage::new(800, 600);
    let owner = Stage::owner(1);
    let size = |width, height| Size { width, height };
    let mut layer = |layer, edge, size| {
        let id = stage.desktop.create_layer(owner.clone(), layer, edge, size);
        let id = id.unwrap();
        stage.admit(id);
        id
    };
    let background = layer(Layer::Background, Edge::Fill, size(0, 0));
    let bar = layer(Layer::Panel, Edge::Top, size(0, 36));
    layer(Layer::Overlay, Edge::Center, size(300, 80));
    let progress = stage.desktop.start_progress();
    stage.draw(background);
    stage.frame();
    assert_eq!(stage.drawn, 0, "the picture of the loader stays");
    assert!(stage.desktop.start_progress() > progress);
    stage.draw(bar);
    stage.frame();
    assert_eq!(stage.drawn, 800 * 600);
    stage.check("the first picture");
}

#[test]
fn windows_that_are_early_get_the_same_place() {
    let place = |early: bool| {
        let mut stage = Stage::new(1000, 700);
        stage.desktop.set_motion(false);
        let mut frames = Vec::new();
        if early {
            frames = vec![
                stage.window("Eins", 300, 200),
                stage.window("Zwei", 320, 180),
            ];
        }
        stage.layer(Layer::Background, Edge::Fill, 0, 0);
        stage.layer(Layer::Panel, Edge::Top, 0, 36);
        stage.layer(Layer::Panel, Edge::Left, 56, 0);
        stage.settle();
        if !early {
            frames = vec![
                stage.window("Eins", 300, 200),
                stage.window("Zwei", 320, 180),
            ];
        }
        stage.settle();
        frames
            .into_iter()
            .map(|id| stage.frame_of(id))
            .collect::<Vec<Rect>>()
    };
    assert_eq!(place(true), place(false));
}

#[test]
fn the_shell_brings_windows_back_to_their_places() {
    use synordel_contracts::common::Rect as Place;
    use synordel_contracts::compositor::shell_control::WindowPlace;
    let place = |context, x, y, width, height| WindowPlace {
        context,
        frame: Place {
            x,
            y,
            width,
            height,
        },
        ..Default::default()
    };
    let mut stage = Stage::with_shell();
    let name = || String::from("component-2");
    let first = stage.window("Eins", 300, 200);

    // Known by its instance, at once.
    stage.act(|desktop| desktop.place_window(name(), 2, place(0, 100, 90, 402, 337)));
    stage.settle();
    assert_eq!(stage.frame_of(first), Rect::new(100, 90, 402, 337));

    // The next ones when they are made, each only once; another context keeps
    // the keyboard where it is.
    let far = place(7, 200, 100, 302, 237);
    stage.act(|desktop| desktop.place_window(name(), 0, far));
    let maximized = WindowPlace {
        maximized: true,
        ..place(0, 0, 0, 10, 10)
    };
    stage.act(|desktop| desktop.place_window(name(), 2, maximized));
    let second = stage.window("Zwei", 300, 200);
    assert_eq!(stage.focused(), Some(first));
    let third = stage.window("Drei", 300, 200);
    assert_eq!(stage.focused(), Some(third));
    assert_eq!(stage.frame_of(third), AREA);
    let fourth = stage.window("Vier", 300, 200);
    let windows = stage.desktop.windows();
    let of = |id| windows.iter().find(|w| w.id == u64::from(id)).unwrap();
    assert_eq!(of(second).context, 7);
    assert_eq!((of(second).frame.x, of(second).frame.width), (200, 302));
    assert!(of(third).maximized && !of(fourth).maximized);
    assert_eq!(of(fourth).context, 0);

    // Minimised ones stay so and are the last to come back.
    let small = WindowPlace {
        minimized: true,
        ..place(0, 100, 90, 402, 337)
    };
    stage.act(|desktop| desktop.place_window(name(), 0, small));
    let fifth = stage.window("Fünf", 300, 200);
    assert_eq!(stage.focused(), Some(fourth));
    let windows = stage.desktop.windows();
    assert_eq!(windows.last().unwrap().id, u64::from(fifth));
    assert!(windows.last().unwrap().minimized);

    // Nobody waits for ever.
    stage.act(|desktop| desktop.place_window(name(), 0, small));
    stage.wait(10_500);
    stage.act(|desktop| desktop.tick());
    let sixth = stage.window("Sechs", 300, 200);
    assert_eq!(stage.focused(), Some(sixth));
    stage.check("places");
}

#[test]
fn repetition_follows_the_settings() {
    let mut stage = Stage::with_shell();
    let window = stage.window("Eins", 300, 200);
    assert!(stage.desktop.set_key_repeat(0, 30).is_err());
    assert!(stage.desktop.set_key_repeat(400, 0).is_err());
    stage
        .act(|desktop| desktop.set_key_repeat(1000, 10))
        .unwrap();
    stage.act(|desktop| desktop.key(A, true));
    stage.wait(950);
    assert_eq!(stage.typed(window), "a");
    stage.wait(270);
    assert_eq!(stage.typed(window), "aaa");
    stage.act(|desktop| desktop.key(A, false));
}

#[test]
fn a_display_is_above_overlays_and_takes_nothing() {
    let mut stage = Stage::with_shell();
    let window = stage.window("Fenster", 300, 200);
    // The display exists first: the order comes from the kind.
    let display = stage.layer(Layer::Display, Edge::Center, 280, 64);
    let notice = stage.layer(Layer::Notice, Edge::Center, 280, 64);
    let overlay = stage.layer(Layer::Overlay, Edge::Fill, 0, 0);
    stage
        .act(|desktop| desktop.set_layer_visible(overlay, true))
        .unwrap();
    stage.settle();
    let area = stage.desktop.content(display).unwrap();
    let (x, y) = (area.x + area.w / 2, area.y + area.h / 2);
    let at = (y * 1000 + x) as usize;
    let seen = |stage: &mut Stage| stage.whole()[at];
    for (layer, color) in [(display, 0x00ff_0000), (notice, 0x0000_ff00)] {
        stage.change(layer, Rect::new(0, 0, 280, 64), 0xff00_0000 | color);
    }
    stage.settle();
    assert_eq!(seen(&mut stage) & 0x00ff_ffff, 0x00ff_0000);
    // Without the display, the overlay covers the notice as before.
    stage
        .act(|desktop| desktop.set_layer_visible(display, false))
        .unwrap();
    stage.settle();
    assert_ne!(seen(&mut stage) & 0x00ff_ffff, 0x0000_ff00);
    stage
        .act(|desktop| desktop.set_layer_visible(display, true))
        .unwrap();
    stage.settle();
    assert_eq!(stage.focused(), Some(overlay));
    stage.click(x, y);
    assert!(stage.clients[&display].pointer.is_empty());
    let down = |event: &PointerEvent| event.kind == PointerKind::Down;
    assert!(stage.clients[&overlay].pointer.iter().any(down));
    assert_eq!(stage.clients[&overlay].close, 0);
    assert_eq!(stage.focused(), Some(overlay));
    assert!(stage.window_info(window).focused);
}
