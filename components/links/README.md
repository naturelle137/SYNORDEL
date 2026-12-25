# Links

The trusted part behind links in text: `synordel.desktop.Links`
(`contracts/links.sidl`). Format and rights: `docs/contracts.md` "Links in
text".

- Who asks is told by the component manager (`Components.document`), so a
  client cannot speak for another object.
- The popup is a surface of this component above the client's window
  (`Chooser`): the client sees none of it and cannot press its keys. It shows
  objects of the user, not those of the system or in Recovery.
- Grants that ended are remembered in memory, so that undo brings them back.
  After a restart of this component such a link has to be confirmed again.
- Limits: 3000 ids of one text, 32 per `mentions`, 20 references per page,
  sentences from texts up to 1 MiB.

Tests: `components/note/tests/links.rs` (with hostile client),
`tests/system/links.steps`.
