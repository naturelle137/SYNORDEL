# Object space

Shows and organises everything in the store. Component `object-space`; the
action service trusts this id with the mandate of the user.

- **Data:** `library.rs` reads the information about all objects and the members
  of all collections once and follows the events of the store. Contents,
  versions and relations are read when they are shown.
- **Changes** go through the action service, with undo (Ctrl+Z, also several
  times). It has no action for places in a field and for contexts; those are
  transactions of the store in the name of the user, undone with their token.
- **Erasing** needs `NeedsConsent` answered in the dialog of the desktop. This
  component does not hold `Consent` and must not: it says what to do and repeats
  the call when the user presses the button again.
- **Places:** `lib/objects-ui`, `places`. Outside of collections and contexts
  objects arrange themselves.
- **Internal objects** (`system/…` except collections and contexts, `console/…`)
  appear only under "System objects".
- **Search:** results of `ObjectStore.query`, marks and excerpts from
  `lib/objects-ui`, `search`, which compares words like the index.

| Keys | |
|---|---|
| Ctrl+F, Ctrl+N, Ctrl+Shift+N | search, new note, new collection |
| Ctrl+1 … 4 | field, list, days, relations |
| Enter, F2, Delete | open, rename, to Recovery |
| Backspace or Alt+Left, Alt+Right | back, forward |
| Ctrl+I, Ctrl+Z, Ctrl+A | details, undo, select all |

Tests: `tests/space.rs` with the real action service and a store in memory,
pictures in `build/object-space`; in the machine `tests/system/objects.steps`.
