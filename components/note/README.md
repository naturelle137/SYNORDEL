# Notes

Editor for objects of kind `text/*`. Besides the window it has `document`, this
one object for reading and writing, and `links`. Its name is the title.

## Links (`src/linking.rs`)

Format and rights: `docs/contracts.md` "Links in text". A link is one unit for
the caret, selection, search, undo and merging (`lib/ui` atoms). What the note
knows about a target comes from the `links` service; the text alone tells
nothing. A link without grant is shown as such and confirmed by the user.

## How text is kept (`src/keep.rs`)

| When | What |
|---|---|
| 0.5 s after the last key, at the latest every 0.8 s | the difference to the last version goes into the property `draft` of the object |
| 8 s after the last change, after 90 s without a pause, Ctrl+S, before anything with versions, on closing | a version, with a message made from the changed lines; the draft goes |
| next start with a draft | the text is there again |

So a crash of the note, the store or the machine costs at most the last 1.2 s
plus one transaction, and versions stand for steps of work, not for keys. Only
one change of the object is on its way at a time. If the store ends meanwhile
the change is sent again, and a version that is already there is recognised by
its content.

The draft holds the text of a version before that version is written. A draft
whose text a version after its base already has (it could not be removed, or
the component ended first) is dropped at the next start.

If somebody else has changed the object, changes of different lines are joined.
For the same lines the user decides; the other text stays as a version. A
change that only ticks tasks (`task.tick`) is joined with anything typed, also
in the ticked line, as long as that line keeps its words.
Until then there is only the draft, also on closing; one that failed is written
again after 2 s.

Closing goes only when the next start would find the text as it is: a draft of
something that was taken back is removed first. If neither draft nor version can
be written (a store that refuses, in a conflict also a difference over 20 KiB),
or after 4 s, the user is asked. A change of somebody else that is joined while
closing does not stop it; one that needs the user's choice does.

A launch argument `line` places the caret at the end of that line.

A note called "Neue Notiz" or "New note" is named after its first line with the
first version, and goes on being called like it until somebody renames it. As
long as that is so, the name is not shown above the text.

The number in the title bar is that of the current version as in the list of
versions, not how many there are: other branches count, too.

## Tests

`tests/links.rs` runs note, `links` service and store together.
`tests/flows.rs` runs everything against the real store in memory, with its
restarts and errors, and saves pictures to `build/note`. In the machine:
`tests/system/notes.steps` and `links.steps`.
