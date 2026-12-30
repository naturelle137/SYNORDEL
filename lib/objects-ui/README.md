# Parts for applications that show objects

On top of `lib/appkit`; the module list is in `src/lib.rs`.

- **Places in a field** (`places::Places`): property `tiles` of the collection
  or context, in the format of the desktop shell (`components/shell/src/layout.rs`),
  so a tile lies at the same place on the desktop and in the object space.
  Objects without a place get a free one; nothing is stored until something is
  moved.
- **Pictures:** `content::decode` sends the bytes to `decoder-png` or
  `decoder-jpeg`, whichever they begin like, and checks what comes back. A picture that ends the decoder is not sent again.
- **Versions:** `Versions::load` numbers them over all branches;
  `timeline(…)` shows them with the branches as lanes.
- **Structure in notes** is plain text (`markup`): `# `, `## `, `### `, `- `,
  `1. `, `- [ ] `, `> `, `**bold**`, `` `code` ``.
- **Dragging** out of lists: `drag::grip` and `drag::target`.

## Tests of applications

Feature `testing`: `System` runs the real action and settings service on an
object store in memory, `Live` puts the application on the stage of the toolkit
while these services answer. Example: `components/note/tests/flows.rs`.
