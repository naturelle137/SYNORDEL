# PNG decoder

Serves `contracts/image.sidl`. A picture is a file from somewhere, so the code
that interprets it lives in this component, which may write to the log and
nothing else. Applications send the bytes and get pixels; other formats get a
component of their own behind the same contract.

- All colour types, depths and Adam7. Colours are taken as sRGB, 16 bits are
  rounded to 8, `tRNS` is applied, everything else in the file is ignored.
- A damaged file gives the rows before the damage (`Decoded.rows`).
- At most 64 MiB of file and 48 million pixels, one picture at a time on a
  thread of its own. With `limit` rows are averaged while they are read, so a
  preview costs no more memory than its size (interlaced pictures excepted).

Tests: `tests/files.rs` compares with the crate `png` and changes files at
random; `FUZZ_ROUNDS=400000 cargo test -p synordel-decoder-png` plays longer.
