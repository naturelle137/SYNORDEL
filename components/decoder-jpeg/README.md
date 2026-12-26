# JPEG decoder

Serves `contracts/image.sidl`, like `decoder-png`: it may write to the log and
nothing else. Applications send the bytes and get pixels.

- Baseline, extended and progressive, 8 bits, grey and colour with any
  subsampling (`zune-jpeg`). Arithmetic coding, 12 bits, lossless and the four
  colours of print files are refused.
- Pictures come out the right way up: the orientation in Exif is applied, and
  `info.size` is that of the turned picture.
- A file that is cut off gives the rows before the cut (`Decoded.rows`); a
  progressive one gives all of it, coarse. Wrong bytes inside of a complete
  file cannot be told from a picture and show as disturbances.
- At most 64 MiB of file and 48 million pixels, one picture at a time on a
  thread of its own. With `limit` the picture is read at 1/2, 1/4 or 1/8 of its
  size where that is enough.

Tests: `tests/files.rs` compares with the pictures that were encoded and
changes files at random; `FUZZ_ROUNDS=400000 cargo test -p
synordel-decoder-jpeg` plays longer.
