# Third-party components

| Crate / asset | Used by | Licence | Reason |
|---|---|---|---|
| Manrope, Inter, JetBrains Mono (`brand/fonts`) | desktop | OFL-1.1 | brand type, interface type, console type |
| blake3 (`pure`) | `lib/store` | CC0-1.0 or Apache-2.0 | content addresses and checksums of the object store, SIMD without C |
| unicode-normalization | `lib/store` | MIT or Apache-2.0 | accents in the search index |
| ttf-parser | `lib/gfx` | MIT or Apache-2.0 | reads outlines, character maps, kerning and mark anchors of fonts; safe, no allocation |
| libm, core_maths | `lib/gfx` | MIT | square root and trigonometry without `std` |
| unicode-segmentation | `lib/gfx` | MIT or Apache-2.0 | caret steps and words after UAX #29 |
| png | `tools/assets`, tests | MIT or Apache-2.0 | contact sheets and reference pictures on the host; not in the system |
