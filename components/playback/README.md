# Playback

Component `playback`, `Playback` of `contracts/media.sidl`: the one piece that
is played, with or without a window. Clients: `player` (window), `actions`
(`media.*`), `shell` (bar).

- A client hands over the bytes of the file; `playback` has no grant for the
  store. It holds them until another piece comes.
- A file that cannot be read leaves a playing or paused piece as it is.
- `load` has the decoder check the whole file, once. Ten seconds are decoded
  ahead (`decoder-audio`). A decoder that ends is connected again, gets the
  file with the index of that check and reads on; five failures in a row end
  the piece.
- One stream of the mixer, one second ahead. A pause or seek closes it, so it
  is heard at once; a mixer that ends is taken up where the sound was.
- A restart of `playback` itself ends the music: it remembers nothing.

Tests: `src/deck.rs` (what is queued and where the sound is),
`tests/system/player*.steps` (the whole path, and
`player-load.steps`: a minute under load while a component ends every second,
`player-load-flac.steps`: the same for a FLAC that takes longer to check than
a decoder lives;
`cargo xtask test system player-ten-minutes` is the same for ten minutes).
