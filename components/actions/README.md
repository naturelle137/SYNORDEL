# Action service

`contracts/actions.sidl`: every function of the system behind one interface,
the same for the desktop, the console, the intent service and agents.

A call is: find the action → check the arguments → check the mandate → ask for
consent if nothing can bring it back → take one from the budget → do it → write
it down. `reason()` tells the user why the last request failed.

## Who may do what

The manifest decides who is connected, `src/policy.rs` for whom they speak:

| Component | Mandate |
|---|---|
| `shell`, `object-space`, `console`, `configuration`, `monitor` | the user: everything |
| `intent` | the user, who has confirmed the plan |
| all others | nothing on objects; they can offer actions |

`delegate` derives a narrower mandate. Checks go through the whole chain up to
the first one, so a delegate never has more than those above it, and `revoke`
ends everything derived. A mandate also ends with the connection that gave it.
With `scope`, every object in the arguments has to be a direct member of that
collection, results contain only members, and new objects are put into it. An
object in several collections stays in those outside. Actions of other
components do not know the scope, so an object they leave open has to be named.

An action can be irreversible for one call only (`exchange.export` that
overwrites); `effect` tells which. Irreversible actions need the user each time. The shell shows the preview, gets
a token from `Consent.grant` and passes it to `invoke_with_consent`; the token
works once, for this call, for two minutes. Everybody else calls
`invoke_when_agreed`: the shell gets `requested`, the call waits for the answer
(ten minutes at most) and is carried out at once. Plain `invoke` is refused with
`NeedsConsent` instead, and repeated after the answer. If erasing several
objects stops halfway, the call succeeds and its summary says what is left.

The preview the user is asked with tells objects of one name apart (place,
time, order of creation); the reason given to the caller does not.
`Consent.items` lists the objects of an open request.

## Import

`exchange.import` (`src/import.rs`) reads the files of `contracts/exchange.sidl`
and makes objects: PNG a picture, UTF-8 text and Markdown a note, everything
else the unchanged bytes. Name, time of the file and origin go with them.
Content that an object of the user has already (size and BLAKE3) is not made
again; the answer holds that object. A file that cannot be taken is named in
the summary and the rest goes on. One call is one transaction. Content that
does not fit into one is written to objects that wait in Recovery, which the
transaction brings out. Largest file: `LARGEST_IMPORT`.
Files are chosen by `files` (paths) or `marks` (16 bytes per path,
`import_mark`): a message holds 64 KiB, so a large selection is sent as marks.

A side file (`*.synordel.toml`, `src/side.rs`) restores name, kind, tags, text
properties, time, collections and relations of the files it describes
(`src/restore.rs`); it is not imported itself. A described file counts as there
already only if name and kind agree too. Relations are restored only where one
end is new. Of several descriptions of one path or collection the latest export
holds; a relation comes back only if the latest export that describes one of its
ends names it.

## Export

`exchange.export` (`src/export.rs`) writes objects and collections through
`ExchangeWriter`: notes as `.md`, everything else its unchanged bytes, a
collection as a folder (3 levels; deeper ones are flattened). Names are valid on
Linux and Windows; equal names get a number. One side file per call:
`<folder>/<folder>.synordel.toml` for one collection, else
`<first file>.synordel.toml`. A file with the same content is left alone; the side file is
written anew, for it holds the time of the export (`exported`). One
with other content makes the call irreversible: the preview names it, and the
argument `replace`, set by the service, binds the consent to these files. All
files are staged before any gets its name. No undo: files stay on the host.
System objects, console objects and Recovery are left out. Largest object 128
MiB, most 4096 per call.

## Tasks

A task is a line of a note, `- [ ] like this` (`lib/actions`, `tasks`: the one
reading of them and an index derived from the notes; nothing is stored).

| Action | |
|---|---|
| `task.find` | rows of `[note, line, words]` of what is open; at most 200 rows and 24 KiB of words |
| `task.tick` | sets the sign of one line as a new version of the note, the draft included; `done` = false opens it again |
| `task.open` | the note at the line (launch argument `line`) |

`task.tick` never guesses. With `note` and `line` the line must still have the
words (or be the only one that has them). By words alone, one task must have all
of them; several, or only parts of words, answer with rows to choose from and
change nothing. Its undo is the opposite tick, not the token of the store, so
what was written since stays.

## Undo and log

Each reversible action is one transaction of the store; its token is part of
the log, so undo works after a restart too. Several changes of one object are
taken back one after the other, newest first; not over later changes. Only
undo of other components' actions ends with them. `system.undo` takes back the
newest action, or all steps of a plan; beyond eight it says how many. If that is impossible because of a later
change, it says so once and goes on with the one before the next time.

The log is in objects of kind `system/audit`: 64 entries each, the newest 16
objects are kept. It has everything except what the user only looks at, and
all refusals. No action can change these objects.

## Network

`network.show` (`src/network.rs`) opens the system monitor on the page about
the network. `network.block` is reversible; its undo exists for the user only,
so an agent cannot lift a block confirmed since. `network.allow` and
`network.disconnect` need the user.

## Actions of other components

`lib/actions` has the provider side with an example. Ids are `noun.verb`; the
prefixes in `catalogue::RESERVED` belong to the system. All descriptors of
others together have 20 KiB, because the list is one message.

A new action of the system: descriptor and phrases in `src/catalogue.rs`, texts
in `i18n/`, the work in `objects.rs` or `system.rs`, goals in
`lib/intent/tests/corpus/`.
