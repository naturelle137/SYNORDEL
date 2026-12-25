# Configuration

Component `configuration`. Settings, their groups, texts and choices come from
`contracts/settings.sidl`; a new setting of the service appears by itself.
Values are set through `Settings.set`, versions of the configuration are
restored through the action `object.restore_version`, both with undo. A typed
text is set 0.7 s after the last key and on closing, which waits up to 1.5 s for
the answer.

`intelligence.enabled` is not shown, because this version has no model that it
could switch off. The page about intelligence states what is true of this version (no model,
nothing sent for it, mandates) and lists from the audit log what others than the
user have done. Change its texts when a model is added.

The page about the network adds to its setting the state from `NetworkStatus`
and `TimeSync` and says what is sent. The argument `page` opens a page directly.

`src/licences.rs` lists the software and fonts of others with their licence
texts (`licences/`). A test compares the list with `Cargo.lock`: a new crate in
the system needs its text there, one that only builds or tests an entry in
`NOT_INSIDE`, one that is only listed and never compiled in `NOT_BUILT`.
