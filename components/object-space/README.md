# Object space

Shows and organises everything in the store. Component `object-space`; the
action service trusts this id with the mandate of the user.

- **Data:** `library.rs` reads the information about all objects and the members
  of all collections once and follows the events of the store. Contents,
  versions and relations are read when they are shown.
- **Changes** go through the action service, with undo (Ctrl+Z, also several
  times). It has no action for places in a field and for contexts; those are
  transactions of the store in the name of the user, undone with their token.
- **Erasing** is a call of `Actions.invoke_when_agreed`: the desktop asks the
  user, and it happens when they agree. This component does not hold `Consent`
  and must not.
- **Places:** `lib/objects-ui`, `places`. Outside of collections and contexts
  objects arrange themselves.
- **Open tasks:** `tasks.rs`, a place of lines, not objects: what is open in
  the notes (`task.*` of the action service; the index of `lib/actions` read
  from the store), by note, optionally only the current context. The current
  context is the one with the newest `active` property.
- **Internal objects** (`system/…` except collections and contexts, `console/…`)
  appear only under "System objects".
- **Exchange folder:** `exchange.rs`, `view/exchange.rs`. A place outside of
  the store: files of the host, not objects. Read every few seconds while it is
  shown. Importing is `exchange.import` (button, or files dragged onto "All
  objects"), exporting `exchange.export` (button, or objects dragged onto the
  place). A denial of an overwrite changes nothing.
- **Search:** results of `ObjectStore.query`, marks and excerpts from
  `lib/objects-ui`, `search`, which compares words like the index.

| Keys | |
|---|---|
| Ctrl+F, Ctrl+N, Ctrl+Shift+N | search, new note, new collection |
| Ctrl+1 … 4 | field, list, days, relations |
| Enter, F2, Delete | open, rename, to Recovery |
| Space, in Open tasks | tick |
| Backspace or Alt+Left, Alt+Right | back, forward |
| Ctrl+I, Ctrl+Z, Ctrl+A | details, undo, select all |

Tests: `tests/space.rs` with the real action service and a store in memory,
pictures in `build/object-space`; in the machine `tests/system/objects.steps` and
`tests/system/import.steps` and `export.steps`.
