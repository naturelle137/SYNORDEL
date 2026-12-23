# Parts for applications that show objects

On top of `lib/appkit`; the module list is in `src/lib.rs`.

- **Places in a field:** property `field` of the collection, a list of
  `[object, x, y]` in logical pixels (`places::Places`). The object space and
  everything else that shows the field of a collection use it, so a tile is
  where the user has put it. Objects without a place get a free one from
  `arranged`; nothing is stored until the user moves something.
- **Pictures:** `content::decode` sends the bytes to `decoder-png` and checks
  what comes back. A picture that ends the decoder is not sent again.
- **Versions:** `Versions::load` numbers them over all branches;
  `timeline(…)` shows them with the branches as lanes.
- **Structure in notes** is plain text (`markup`): `# `, `## `, `### `, `- `,
  `1. `, `- [ ] `, `> `, `**bold**`, `` `code` ``.
- **Dragging** out of lists: `drag::grip` and `drag::target`.

## Tests of applications

Feature `testing`: `System` runs the real action and settings service on an
object store in memory, `Live` puts the application on the stage of the toolkit
while these services answer. Example: `components/note/tests/flows.rs`.
