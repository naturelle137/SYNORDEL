# Compositor

Only client of the display. Provides `synordel.desktop.Compositor` (windows),
`synordel.desktop.ShellControl` (desktop shell only), `synordel.input.Sink`
(input drivers). Contracts: `contracts/compositor.sidl`, `contracts/input.sidl`.
Looks: `docs/design.md`.

| Path | Content |
|---|---|
| `src/desktop` | the desktop as a state machine: no channels, no clock; every host test drives it directly |
| `src/service` | contracts in front of it, display behind it |
| `tests/random.rs` | random sessions; after each step partial repaints = whole repaint (`SEEDS=5000` for a long search) |
| `tests/windows.rs`, `tests/service.rs` | behaviour step by step; the whole component between played neighbours |
| `examples/frames.rs` | time for a picture at 1920x1080 |

## Rules

- **Device pixels** in all events, states, buffers and damage. Logical pixels
  only in `Options` and layer sizes, because nobody knows the scale before.
- **No memory of a component is mapped:** it could be taken back (lease) or
  change. The kernel copies damaged rows into the compositor's own picture;
  everything else works on that. Limits: 64 surfaces and 160 MiB of pictures
  for each connection.
- **Displays:** `display-virtio` is preferred to `display` (framebuffer of the
  firmware); the start waits 700 ms for it. It is taken back when it returns.
- **New size** (`preferred_mode`): another buffer on the same connection; the
  old picture stays until everything shown has drawn its new size, at most
  60 ms. Windows are fitted on screen but keep the place the user gave them.
  Log: `the desktop has WxH after N ms`.
- **Pointer:** the display draws it if it can (images up to 64 pixels), else it
  is part of the picture.
- **Pacing:** at most 60 pictures per second, the first change after a pause at
  once. The reply to `commit` comes when the picture is on screen; one picture
  per surface at a time; hidden surfaces wait 200 ms.
- **Order from below:** background, windows, panels, popups, notices, overlays,
  displays, cursor. What an opaque surface covers is not drawn. The pointer
  passes through a display.
- **New sizes:** a window keeps its frame until the component has drawn the new
  size, at most 100 ms; while an edge is dragged any size on the way is shown.
- **Keyboard:** the visible overlay, else the surface the user has chosen, else
  the topmost window, else the background. A new window gets it, but one of
  another component stays directly below the active window if that got text
  within the last second (Enter, a click, shortcuts of the desktop and Space
  without text before it end it). After a restart of the compositor the window
  that had the keyboard gets it back in any case.
  Who loses it gets releases for all held keys, who gets it presses for held
  modifiers. Panels take it only with Ctrl+Alt+Tab.
- **Chooser** (`synordel.desktop.Chooser`, for trusted services): a popup at a
  place in the focused window of another component. While it is shown the keys
  that choose (Up, Down, PageUp, PageDown, Enter, Escape, unmodified) go to it,
  everything else on to the window. It closes when the window loses the focus.
- **Shortcut for an overlay** (`intent`, `overview`): following keys wait up to
  3 s for the overlay, so typing on is safe.
- **Clipboard:** `copy` within 10 s after a key or click in a window of the same
  connection; `paste` once within 2 s after Ctrl+V, Shift+Insert or a click, and
  after Enter or Space once the user has turned to the window (click, choice,
  Menu, F10, Tab). Other typing opens nothing.
- **Closing:** `close_requested`; nothing at all from the component for 5 s, or
  a full channel = `responding: false`, event `unresponsive`, warning in the
  title bar. The next close removes the window. Any request makes it
  responding again.
- **Start:** the loader's picture stays untouched, only its line grows, until
  the background and all panels have a picture (400 ms after the background at
  the latest; without a shell windows appear after 8 s).
- **List for the shell** (`windows`): always fits into a message. At most 256
  windows, with very many of them shorter titles; an icon only if it exists.
- **Input drivers** come and go: keys and buttons of a closed `Sink` are
  released.

## Keys of the desktop

| Keys | Effect |
|---|---|
| Ctrl+Space | event `intent` |
| Ctrl+Tab, Ctrl+Shift+Tab | next, previous window; held 350 ms: event `overview`, `overview-end` with the release of Ctrl |
| Super | event `overview` |
| Alt+F4 | close |
| volume keys, mute | events `volume-up`, `volume-down`, `volume-mute` |
| Ctrl+Alt or Super + arrows | halves, quarters, full size, minimise |
| Alt+F7, Alt+F8 | move, resize with arrows (Ctrl: single pixels), Enter, Esc |
| Ctrl+Alt+Tab | keyboard to background, panels, window in turn |
| Ctrl+Alt+1…9, PageUp, PageDown | events `context-…` |
| Ctrl+Alt+L, Super+L | event `lock` |
