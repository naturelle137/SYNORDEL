# Console

Command line on typed values. Actions of the `actions` service and the
console's own commands (`src/commands.rs`) have the same descriptor, so help,
completion and argument checks are shared.

## Language (`src/language`)

`[name =] [preview] command argument… | command argument…`, or `$name | …`

- Argument: `parameter:value` or a value alone. Alone it goes to the first
  parameter, to a required one, or to one whose few choices contain it; further
  words extend the text before.
- Value: word, `"text"` (`\"`, `\\`, `\n`, `\t`), `$variable`, list `a,b`. The
  type of the parameter decides what a word means.
- Through `|` flow tables, facts, texts and values (`src/data.rs`). An action
  gets the objects of a table for its first required object parameter: all at
  once if that is `many`, otherwise one call each. It hands its input on if it
  has no result.
- Objects are named by exact name or identity (32 hexadecimal digits). No
  guessing: a similar name is only suggested, several with one name are an
  error. A missing object is made if the parameter has a `creator`.
- Names of commands, parameters and columns are English in both languages;
  own commands also have a German name.

## Rules

- `preview` in front: actions are only described, nothing changes.
- `undo` takes back the last line of this console, last change first.
- `mandate` delegates a narrower mandate to the console itself. It never falls
  back to the wide one: when the action service restarts, actions fail until
  `mandate all`.
- Irreversible actions wait for the consent of the user in the dialog of the
  desktop.
- `network`/`netz` lists what every component with a network grant may reach,
  has reached and was refused; `connections`/`verbindungen` the open
  connections. Both read `NetworkActivity`; changes are the actions
  `network.*`.
- History: object of kind `console/history`, one command per line, written two
  seconds after the last command and on closing. The newest 1000 commands within
  48 KiB; a command over 4 KiB is not kept.

## Tests

`tests/commands.rs` runs lines against a small system in memory
(`tests/common`), `tests/view.rs` the interface; pictures in `build/console`.
In the machine: `tests/system/apps.steps`.
