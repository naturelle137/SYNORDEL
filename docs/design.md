# Desktop design

Precise, sovereign, timeless technological minimalism. Sources:
`docs/concept/brand-system.md`, `docs/concept/iconography.md`. This file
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
  one with a 45° marker · centre: title of the focused view · right: running
  tasks/agents, keyboard layout, clock with date.
- **Rail (left, 56):** Object Space, applications, running ones marked with a
  bar; Configuration at the bottom. Label on hover.
- **Desktop plane = object field of the context:** the objects of the current
  context as tiles (type glyph, name, relative time) on an 8 px grid over a
  sparse point raster. Open with a double click, move by dragging. An empty
  context says in one sentence what to do and shows the intent shortcut.
- **Windows** are views of objects: title bar with type icon, object name,
  secondary text (state such as "Version 7 · saved"), buttons minimise,
  maximise, close as 12 px 45°/90° glyphs. Move, resize at all edges, snap to
  halves and quarters, double click maximises.
- **Intent (Ctrl+Space, also click in the bar):** overlay at one third height,
  640 wide. One input line; below it suggestions while typing; Enter shows the
  plan: understanding, numbered steps with icon and effect (observe,
  reversible, irreversible), who proposed it. Enter runs it, Esc goes back.
  Reversible one-step plans run at once. Afterwards a line with the result
  and "Undo".
- **Undo everywhere:** every reversible action reports for 8 s at the bottom
  with an undo button; Ctrl+Z works in the object space.
- **Overview (mark or Ctrl+Tab held / Super):** all views of all contexts.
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
