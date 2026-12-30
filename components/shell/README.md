# Desktop shell

The bar, the rail, the object field of the current context, the overview, the
intent overlay and reports. Only holder of `ShellControl` and `Consent`. Looks:
`docs/design.md`. Every part is an interface on a layer of its own (`src/view`);
all of them show one `State` and are told when it changes.

| Layer | Part |
|---|---|
| panel top, left | `Bar`, `Rail` |
| background | `Plane`: tiles of the current context |
| notice | `Notices`: reports, 8 s each; only as large as they are |
| display, centre | `Volume`: the level after a volume key |
| overlay, whole screen | `Stage`: the one thing that is open (goal, overview, menu, question, greeting). A press beside it closes it |

## Contexts

An object of kind `system/context`. Its members are related with `contains`.
Its properties are written by this component only:

| Property | Content |
|---|---|
| `order` (Int), `active` (Time) | place among the tabs, last use |
| `tiles` (Bytes) | first line `1`, then `<object id> <x> <y> [<width> <height>]` in logical pixels, the one in front last; without a size it is 240 x 56; readers ignore further words; at most 400, further objects lie where there is room |
| `views` (Bytes) | first line `1`, then `<component> <object id or -> <x> <y> <width> <height> <-, m, M>`, from the bottom to the top |

- The number of a context for the compositor is made from its identity, so
  windows keep their context when the shell restarts.
- A store without contexts gets one for each of the two newest collections, and
  the user is greeted, in the language chosen at boot (`lang=en`), which becomes
  the setting.
- Closing a context moves it to Recovery; its views close and come back with it.
- An object created through the desktop appears in the current context.

## What tiles show

`src/previews.rs`: read for tiles in view only, one object after the other,
each with a time limit, so that a damaged, huge or hostile object costs its own
tile. Text: 32 KiB and 48 lines; tasks of a longer note are not counted; the
property `draft` is applied if it belongs to the head. Pictures: decoded at the
size shown by `decoder-png`, 12 Mpx for all. Members of a collection: asked
again after every change of the store.

A box of a task on a tile calls `task.tick` with note, line and words; the
action refuses if the line has changed.

## Arranging

`src/arrange.rs`. "Aufräumen" and the first contexts of a new system share it;
contexts that exist are never arranged by themselves.

## The menu of the plane

The plane lies below all windows, so its menu opens on the overlay layer
(`Opening::Plane`); what is chosen comes back through `State::commands`.

## Views

Views are saved 1.5 s after the last change, for each context whose views have
been opened again in this session. The pause is longer than the end of the
system takes; an end the user has asked for here saves at once and then stops
saving. `ShellControl.place_window` gives a window its place before the
component is started, and after a restart of the compositor.

## Goals

A single plan runs at once if its confidence is 90 or more and it either
changes nothing or is one reversible step with at most three objects.
Everything else is shown first; a plan with an irreversible step needs
Ctrl+Enter or its button. A plan of more than eight steps is one line, its
sentence; the objects are listed on request (`Intent.objects`). The steps
`object.open` and `component.open` are done by the shell, which shows a view
that is open already. The last 50 goals are in an object of kind
`system/goals`.

An unclear goal comes back as a question (`Intent.converse`): the line empties
for the answer, the candidates are below. The shell tells the service when it
carried out a step itself (`done`) and when another context is shown
(`moved_on`).

## Actions for others

`context.create`, `.open`, `.close`, `.show`, `.hide`, `desktop.overview` and
`window.close`, `.maximize`, `.minimize` for the
window in front (`src/offers.rs`), with phrases. The bar uses them as well, so everything is in
the same log. The parameter `context` is an object of kind `system/context`,
the current one if it is missing.

## Log

`synordel: desktop ready after … ms`: plane, bar and rail are on screen, with
their objects.

## Tests

`cargo test -p synordel-shell` runs the shell with the real compositor, store
engine, settings, actions and intent service (`tests/common`); display, input
and component manager are played. Pictures: `build/shell`. In the machine:
`tests/system/desktop*.steps`.
