# Audio decoder

Serves `AudioDecoder` of `contracts/media.sidl`. A piece of music is a file
from somewhere, so the code that interprets it lives in this component, which
may write to the log and nothing else. One connection is about one piece.

- WAV (integers of 8 to 32 bits, floating point, `INFO` tags), FLAC
  (`rusty_flac`, comments), MP3 (`nanomp3-core`, ID3). The format follows from
  the content, not from the name.
- Every output is 48 kHz stereo 16 bit; other rates go through a windowed
  sinc, more than two channels give their first two.
- Any place is read without decoding what is before it.
- FLAC: `check` decodes every frame with its checksums, so a cut or damaged
  file is refused before it is played; WAV and MP3 that are cut off play what
  is there. Its answer, an index of at most 1024 frames, lets `reopen` open the
  file in a new decoder without decoding it: that must take less time than a
  decoder lives under load.
- The encoder delay of MP3 stays in the output.
- At most 128 MiB of file.

Tests: `tests/files.rs` with self-made files (`xtask/src/tone.rs`), also
changed at random; `FUZZ_ROUNDS=100000 cargo test -p synordel-decoder-audio`
plays longer.
