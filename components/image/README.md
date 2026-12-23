# Pictures

Viewer for `image/png`. Grants besides the window: `document`, the one object,
and `decoder`, the component `decoder-png`. The viewer sends the bytes there
and shows the pixels it gets back; if a file ends the decoder, only the decoder
starts again. Damaged files show the rows that can be read.

Wheel, `+` and `-` zoom, dragging and arrow keys move, `0` fits, `1` shows the
original size. Another format needs a decoder component of its own and an entry
in `opens`.
