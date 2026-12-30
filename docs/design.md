# Desktop design

Precise, sovereign, timeless technological minimalism. Sources:
`docs/concept/brand.md`, `docs/concept/iconography.md`. This file
fixes what the interface looks like and how it behaves.

## Signature

- **45° and 90° only.** The brand mark is cut at 45°; so are surfaces: a
  window has square corners with one chamfer (12 px) at the top left, controls
  a 5 px chamfer at top left and bottom right, selection markers are small
  45° squares. No rounded corners, shadows, gradients, blur or glow.
- **Separation by line and plane:** 1 px lines, neighbouring planes differ by
  one step of the neutral scale. The focused window has a 1 px Blue outline
  and a Blue chamfer edge; others a neutral line.
- **Blue is scarce:** focus, selection, primary action, active state. Never
  decoration. State never by colour alone: shape, icon or text as well.
- **Quiet motion:** 120–160 ms, ease-out, position and opacity only; off with
  the setting `appearance.motion`.

## Tokens (`lib/ui` theme, the only place with values)

| Token | Dark | Light |
|---|---|---|
| canvas (desktop) | `#0B1118` | `#E4EAF0` |
| plane (bars, sidebars) | `#101820` Ink | `#EDF2F6` |
| surface (window content) | `#16202A` | `#F4F7FA` Frost |
| raised (cards, inputs) | `#1D2935` | `#FFFFFF` |
| hover | `#253443` | `#E3EBF3` |
| line | `#2B3A49` | `#CBD6E0` |
| line-strong | `#41546A` | `#A5B2C0` Silver |
| text | `#F4F7FA` Frost | `#101820` Ink |
| text-secondary | `#A5B2C0` Silver | `#52606D` |
| text-disabled | `#667482` Slate | `#8794A1` |
| accent (fills, marks) | `#397FCB` Blue | `#397FCB` Blue |
| accent-fill (primary button, text on it) | `#2E6DB5` | `#2E6DB5` |
| accent-text (small text, icons) | `#71ADF0` Light Blue | `#2E6DB5` Deep Blue |
| accent-plane (selection) | `#1B3350` | `#D6E6F7` |
| warning / danger / success | `#E0A458` / `#E5746B` / `#6DBE95` | `#8F5A0A` / `#B3372E` / `#22704B` |

Text on surface at least 4.5:1, icons and lines that carry meaning 3:1.
Spacing 4 · 8 · 12 · 16 · 24 · 32. Row height 32, control height 32, bar 36,
title bar 36. Everything scales with the display scale (100–300 %).

## Type

Inter 13/18 interface, 12/16 secondary, 15/22 reading text; weight 400, 500
for labels, 600 for headings. Manrope 600 for view headings (20/26) and the
brand. JetBrains Mono 13/20 in the console and for identifiers. Greyscale
antialiasing, kerning on, tabular figures in tables and the clock.

## Desktop

- **Boot:** Ink, mark in Blue, wordmark SYNORDEL (Manrope 500, +150) in Frost,
  below it a 2 px line that grows with real start progress. No spinner. The
  desktop replaces it without a mode change or flash.
- **Top bar (36):** mark (opens overview) · contexts as text tabs, the active
  one with a 45° marker on the lower edge; drag changes the order, right button
  renames and closes, `+` creates; too many become narrower, then `+n` ·
  centre: title of the focused view, or "What would you like to do?"; a click
  opens the intent overlay · right: running tasks and waiting requests with the
  log of actions, network (only with an adapter; address and time source on
  hover and press), keyboard layout, volume (card with level, mute and the way
  to Configuration; says so without a sound device), the piece that plays or is
  paused (pause button and title, which opens it), clock with calendar.
- **Rail (left, 56):** Object Space, applications for objects, then those for
  the system; Configuration and power at the bottom. A bar at the edge marks
  what runs: long and blue = focused, short and blue = in this context, short
  and grey = elsewhere. A press starts, focuses, goes through several views,
  minimises the only one. Label beside it on hover.
- **Desktop plane = object field of the context:** the objects of the current
  context as tiles on an 8 px grid over a sparse point raster. Open with a
  double click, move by dragging. Relations of the selected objects are lines
  with their name, which go around other tiles; a name stands where it covers
  no tile and no other name, and above the tiles only if there is no such
  place. What is created on the desktop
  appears here. An empty context says in one sentence what to do and shows the
  intent shortcut.
- **Tiles** are resized at edges and corners (cursor shows which), with
  Ctrl+Shift+arrows, or from the menu (Klein, Mittel 320 x 208, Groß
  480 x 360), in steps of the grid between 240 x 56 and 960 x 720; taken back
  with Ctrl+Z like a movement. The smallest is one line: type glyph, or for
  images a small picture; name; relative time. From 88 px height the line stays
  on top and the content follows: a note its text as formatted in the editor,
  with tasks "n of m done" and the open ones; a picture, whole; a collection the
  names of its first objects; "no preview" if it cannot be read. Text ends
  between two lines, never through one. New tiles and "Aufräumen" leave no tile
  on another.
- **Tasks on a tile** are ticked with one click on the box; by keyboard Space
  goes into the list of the current tile (or Tab), Up and Down choose, Space
  ticks. A tick never moves or opens the tile; it is reported with
  "Rückgängig".
- **"Aufräumen"** puts each group of related objects together, from left to
  right along the relations, wrapped to further rows where the screen is too
  narrow; objects without relations follow below. Sizes stay.
- **First contexts** of a new system show notes, pictures and collections in
  larger tiles (296 wide).
- **Beside the bars** things open with a gap of 4, one at a time; a press
  elsewhere or Esc closes them.
- **Windows** are views of objects: title bar with type icon, object name,
  secondary text (state such as "Version 7 · saved"), buttons minimise,
  maximise, close as 12 px 45°/90° glyphs. Move, resize at all edges, snap to
  halves and quarters, double click maximises.
- **Intent (Ctrl+Space, also click in the bar):** overlay with its top at 22 %
  of the height, so that it grows downwards without moving; 640 wide, above a
  light veil. One input line; below it suggestions while typing (Down chooses,
  Tab takes over, Up brings back earlier goals); Enter shows the plan: numbered
  steps with effect (observe, reversible, irreversible), who proposed it. A
  step that names not all of its objects, here and in the consent dialog, has
  "Show all" (Ctrl+Down in the overlay): one line each with place and time,
  scrolling. More than four meanings of a name are counted below the four. Enter
  runs it, Esc goes back. Reversible one-step plans for at most three objects
  run at once. A plan that cannot be undone runs with Ctrl+Enter or its button
  only. Answers stay in the overlay, value first and large; everything else
  closes it and is reported. An unclear goal gets one question in place of the
  plan: candidates as two-line rows (name; kind, place, time; first words),
  chosen by arrows, pointer or words in the emptied line; Esc closes it without
  effect.
- **Reports** at the bottom, 520 wide, for 8 s (longer while the pointer is on
  them): every reversible action with "Undo", one at a time, earlier ones are in
  the log; parts of the system that have restarted; problems with what to do.
  Ctrl+Z on the plane takes back the last movement or action.
- **Reports in applications** look the same and follow the same rule, 64 above
  the lower edge: clear of a status line and of a report of the desktop.
- **Overview (mark, Super, Ctrl+Tab held):** a lane for each context with live
  pictures of its views; arrows choose, Enter shows. After Ctrl+Tab letting go
  of Ctrl shows the chosen one.
- **Volume keys** (louder, quieter, mute) show the level in the middle of the
  screen for 1.6 s, above whatever is open. Louder and quieter end the silence.
- **System sounds** (notice, refusal, finished task): short, soft sine tones,
  off until the user switches them on; each can be heard in Configuration.
- **Consent:** somebody else wants something irreversible: a dialog with who and
  what; the first button, Enter and Esc refuse, a click beside it puts it off. Agreed, it happens at once; an
  application does not ask a second time.
- **Links:** `@` and a few letters in a note open a choice at the caret (360
  wide, six objects at most: type glyph, name, type and a place; arrows, Enter
  or a click link; Esc leaves the text). A link is its object's name, accent
  colour and underline; grey and dashed until the user has confirmed one that
  came as text; muted with "(in Recovery)" for an object there; with its last
  name after erasing. Click or Alt+Enter opens or confirms, and the status line
  says which. Below the text "Mentioned in" lists what refers to the note, with
  the sentence.
- **First start:** one card with three points, gone with Enter or Esc.
- **Start:** what was open is back in its context and place.
- **Keyboard:** everything reachable without pointer; visible focus: 2 px
  accent outline with 2 px gap.

Shortcuts use Ctrl/Alt combinations because hosts of virtual machines grab
Super; Super works in addition on real hardware.

## Words

No office metaphors: object, collection, context, view, relation, version,
branch, recovery, action, intent (German: Objekt, Sammlung, Kontext, Sicht,
Beziehung, Version, Zweig, Wiederherstellung, Aktion, Absicht). German uses
"du", short sentences, no exclamation marks. Errors say what happened and what
to do.
