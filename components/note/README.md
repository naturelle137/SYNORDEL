# Notes

Editor for objects of kind `text/*`. The only grant besides the window is
`document`: this one object, for reading and writing. Its name is the title.

## How text is kept (`src/keep.rs`)

| When | What |
|---|---|
| 0.5 s after the last key, at the latest every 1.2 s | the difference to the last version goes into the property `draft` of the object |
| 8 s after the last change, after 90 s without a pause, Ctrl+S, before anything with versions, on closing | a version, with a message made from the changed lines; the draft goes |
| next start with a draft | the text is there again |

So a crash of the note, the store or the machine costs at most the last 1.2 s
plus one transaction, and versions stand for steps of work, not for keys. Only
one change of the object is on its way at a time. If the store ends meanwhile
the change is sent again, and a version that is already there is recognised by
its content.

If somebody else has changed the object, changes of different lines are joined.
For the same lines the user decides; the other text stays as a version.
Until then there is only the draft, also on closing.

Closing goes only when the next start would find the text as it is: a draft of
something that was taken back is removed first. If neither draft nor version can
be written (a store that refuses, in a conflict also a difference over 20 KiB),
or after 4 s, the user is asked.

A note called "Neue Notiz" or "New note" is named after its first line with the
first version, and goes on being called like it until somebody renames it. As
long as that is so, the name is not shown above the text.

The number in the title bar is that of the current version as in the list of
versions, not how many there are: other branches count, too.

## Tests

`tests/flows.rs` runs everything against the real store in memory, with its
restarts and errors, and saves pictures to `build/note`. In the machine:
`tests/system/notes.steps`.
