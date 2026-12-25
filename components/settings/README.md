# Settings service

`contracts/settings.sidl`. All settings together are one object of kind
`system/configuration` in the store: a text with one line for each value that
is not the default. Every change is a version with a readable message; restoring
an old version changes the settings.

Without a store the defaults apply and `set` answers `Storage`. The service
waits one second for the store before it is ready, so the desktop starts with
the right theme.

The service only keeps and announces values. The desktop applies them from
`changed`: `appearance.theme`, `appearance.scale`, `appearance.motion`,
`general.locale` and `input.keymap` through `ShellControl`, `input.repeat_*`
and `desktop.start_view` by itself.

`sound.volume.<component>` exists for a component once a value was set; the
mixer applies the `sound.*` values.

A new setting: an entry in `src/definition.rs` and its texts in `i18n/`.
