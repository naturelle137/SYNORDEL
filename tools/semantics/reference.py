#!/usr/bin/env python3
"""Writes lib/semantics/tests/reference.tsv from the reference implementation
(model2vec) and the pinned original. Columns: the code points of the text in
hex, the token strings, the embedding; values separated by spaces.

Usage: reference.py ORIGINAL_DIRECTORY
"""

import json
import pathlib
import sys

from model2vec import StaticModel

TEXTS = [
    "Balkonkasten: Ringelblumen und Schnittlauch im April säen.",
    "Die Steuererklärung muss bis Ende Juli beim Finanzamt sein!",
    "Zahnarzt am 3. Mai um 9:30 Uhr – Versichertenkarte mitnehmen",
    "Straße, Größe, Äpfel, Öl und Übung; STRASSE",
    "U\u0308bung macht den Meister (zerlegt geschrieben).",
    "[ ] Milch  [x] Brot\t[ ] 500 g Mehl\n\n- Eier",
    "„Anführungszeichen“ und ‚einfache‘ … sowie 12,50 € / 100 %",
    "Change the brake pads before the trip to the mountains.",
    "Don't forget: password manager, two-factor codes & backup keys.",
    "ﬁnal ① Ⅻ ２０２６ ｆｕｌｌｗｉｄｔｈ ½ m²",
    "e-mail@example.org https://example.org/a_b?c=1#d",
    "soft\u00adhyphen zero\u200bwidth no\u00a0break",
    "I'm thinking about a raised bed; 2x1 m, ~40 cm high.",
    "Geschenkideen für Oma: ein Fotobuch, warme Socken, Tee.",
    "A sourdough starter needs flour, water and patience 🍞",
    "x",
    "   ",
    "Donaudampfschifffahrtsgesellschaftskapitänsmützenhalter",
]


def main():
    source = sys.argv[1]
    model = StaticModel.from_pretrained(source)
    vocabulary = json.load(open(pathlib.Path(source) / "tokenizer.json"))["model"]["vocab"]
    unknown = model.tokenizer.token_to_id("[UNK]")
    lines = []
    for text in TEXTS:
        ids = model.tokenizer.encode(text, add_special_tokens=False).ids
        tokens = [vocabulary[i][0] for i in ids if i != unknown]
        vector = model.encode([text])[0] if tokens else []
        lines.append(
            "\t".join(
                [" ".join(f"{ord(c):x}" for c in text), " ".join(tokens),
                 " ".join(f"{v:.5f}" for v in vector)]
            )
        )
    target = pathlib.Path(__file__).parents[2] / "lib/semantics/tests/reference.tsv"
    target.write_text("\n".join(lines) + "\n", encoding="utf-8")


main()
