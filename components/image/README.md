# Pictures

Viewer for `image/png` and `image/jpeg`. Grants besides the window:
`document`, the one object, and `decoder` and `decoder-jpeg`, the components
`decoder-png` and `decoder-jpeg`. The viewer sends the bytes to the one they
begin like and shows the pixels it gets back; if a file ends a decoder, only
that decoder starts again. Damaged files show the rows that can be read.

Wheel, `+` and `-` zoom, dragging and arrow keys move, `0` fits, `1` shows the
original size. Another format needs a decoder component of its own, a branch in
`content::Decoders` and an entry in `opens`.
