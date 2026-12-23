#!/usr/bin/env python3
"""Static, subset instances of the variable brand fonts.

Usage: fonts.py <repository root>. Called by `cargo run -p synordel-assets`.
The output is reproducible for one fonttools version: timestamps are kept
from the source fonts.
"""

import logging
import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

INTER = "inter/Inter[opsz,wght].ttf"
MANROPE = "manrope/Manrope[wght].ttf"
MONO = "jetbrainsmono/JetBrainsMono[wght].ttf"

INSTANCES = [
    # The optical size of the interface: 14 is Inter's text master.
    ("inter-regular", INTER, {"wght": 400, "opsz": 14}),
    ("inter-medium", INTER, {"wght": 500, "opsz": 14}),
    ("inter-semibold", INTER, {"wght": 600, "opsz": 14}),
    ("manrope-regular", MANROPE, {"wght": 400}),
    ("manrope-medium", MANROPE, {"wght": 500}),
    ("manrope-semibold", MANROPE, {"wght": 600}),
    ("jetbrainsmono-regular", MONO, {"wght": 400}),
    ("jetbrainsmono-semibold", MONO, {"wght": 600}),
]

RANGES = [
    (0x0020, 0x007E),  # Basic Latin
    (0x00A0, 0x017F),  # Latin-1, Latin Extended-A
    (0x018F, 0x018F), (0x0192, 0x0192), (0x01CD, 0x01DC), (0x0218, 0x021B),
    (0x0237, 0x0237), (0x0259, 0x0259), (0x02BB, 0x02BC), (0x02C6, 0x02DD),
    (0x0300, 0x0328),  # combining marks
    (0x0370, 0x03FF),  # Greek
    (0x0400, 0x045F), (0x0490, 0x0491), (0x04D8, 0x04D9), (0x04E8, 0x04E9),
    (0x1E9E, 0x1E9E),  # capital sharp s
    (0x2000, 0x203E), (0x2044, 0x2044), (0x2070, 0x208E),
    (0x20AC, 0x20AC), (0x20BD, 0x20BD), (0x20BF, 0x20BF),
    (0x2116, 0x2116), (0x2122, 0x2122), (0x2126, 0x2126), (0x212E, 0x212E),
    (0x2150, 0x215E),  # fractions
    (0x2190, 0x2199), (0x21A9, 0x21AA), (0x21B5, 0x21B5), (0x21D0, 0x21D5), (0x21E7, 0x21E7),
    (0x2202, 0x2202), (0x2205, 0x2206), (0x2208, 0x2208), (0x220F, 0x220F),
    (0x2211, 0x2212), (0x2215, 0x221A), (0x221E, 0x221E), (0x2227, 0x222B),
    (0x2248, 0x2248), (0x2260, 0x2261), (0x2264, 0x2265),
    (0x2318, 0x2318), (0x2325, 0x2325), (0x232B, 0x232B), (0x23CE, 0x23CE),
    (0x25A0, 0x25A1), (0x25B2, 0x25C7), (0x25CB, 0x25CB), (0x25CF, 0x25CF),
    (0x2713, 0x2713), (0x2717, 0x2717),
    (0xFFFD, 0xFFFD),
]
# Only the console draws terminal graphics.
MONO_RANGES = [(0x2500, 0x259F), (0xE0A0, 0xE0A2), (0xE0B0, 0xE0B3)]

# Exactly what synordel-gfx applies when it shapes text.
FEATURES = ["kern", "mark", "tnum", "zero", "case"]


def build(root: Path, name: str, source: str, axes: dict) -> None:
    font = TTFont(root / "brand/fonts" / source, recalcTimestamp=False)
    font = instancer.instantiateVariableFont(font, axes)
    options = subset.Options()
    options.layout_features = FEATURES
    options.hinting = False  # synordel-gfx aligns outlines itself
    options.glyph_names = False
    options.notdef_outline = True
    options.name_IDs = [0, 1, 2, 5, 13, 14]
    options.name_languages = [0x409]
    options.drop_tables += ["STAT", "DSIG", "meta", "gasp", "MVAR", "avar", "HVAR"]
    options.recalc_timestamp = False
    subsetter = subset.Subsetter(options)
    ranges = RANGES + (MONO_RANGES if source == MONO else [])
    subsetter.populate(unicodes=[c for a, b in ranges for c in range(a, b + 1)])
    subsetter.subset(font)
    target = root / "brand/generated/fonts" / f"{name}.ttf"
    target.parent.mkdir(parents=True, exist_ok=True)
    font.recalcTimestamp = False
    font.save(target)
    print(f"{target.relative_to(root)}: {target.stat().st_size} bytes, "
          f"{len(font.getGlyphOrder())} glyphs, {len(font.getBestCmap())} characters")


if __name__ == "__main__":
    logging.getLogger("fontTools").setLevel(logging.ERROR)
    for instance in INSTANCES:
        build(Path(sys.argv[1]), *instance)
