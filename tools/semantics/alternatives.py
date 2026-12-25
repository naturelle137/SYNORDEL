#!/usr/bin/env python3
"""Measures other models under the rules of lib/semantics/tests/measure.rs.

Usage: alternatives.py MODELS_DIRECTORY PIECES_DIRECTORY MODEL...

PIECES_DIRECTORY is what `SYNORDEL_DUMP` of the measurement wrote. MODEL is a
directory below MODELS_DIRECTORY. The threshold is chosen on `dev` alone.
"""

import math
import pathlib
import sys

import numpy

DATA = pathlib.Path(__file__).parents[2] / "lib/semantics/tests/data"
FIRST = 5


def rows(name):
    text = (DATA / f"{name}.tsv").read_text(encoding="utf-8")
    return [[f.replace("\\n", "\n") for f in line.split("\t")] for line in text.splitlines()]


def embedder(directory):
    """(embed(texts, is_query) -> unit vectors)."""
    name = directory.name
    if name.startswith("potion"):
        from model2vec import StaticModel

        model = StaticModel.from_pretrained(str(directory))
        return lambda texts, query: unit(model.encode(texts))
    from sentence_transformers import SentenceTransformer

    model = SentenceTransformer(str(directory), device="cpu")
    prefix = ("query: ", "passage: ") if "-e5-" in name else ("", "")
    return lambda texts, query: model.encode(
        [prefix[0 if query else 1] + t for t in texts],
        normalize_embeddings=True,
        batch_size=16,
    )


def unit(vectors):
    length = numpy.linalg.norm(vectors, axis=1, keepdims=True)
    return vectors / numpy.maximum(length, 1e-9)


def load(embed, pieces, name):
    notes = rows(f"{name}-notes")
    queries = rows(f"{name}-queries")
    absent = rows(f"{name}-absent")
    dumped = (pieces / f"{name}-pieces.txt").read_text(encoding="utf-8")
    parts = [line.split("\x1f") for line in dumped.split("\n")[:-1]]
    flat = embed([p for note in parts for p in note], False)
    starts = numpy.cumsum([0] + [len(n) for n in parts])[:-1]
    whole = embed([f"{n[2]}\n{n[3]}" for n in notes], False)
    asked = embed([q[1] for q in queries] + [a[1] for a in absent], True)
    scores = {
        "closest piece": numpy.maximum.reduceat(asked @ flat.T, starts, axis=1),
        "whole note": asked @ whole.T,
    }
    ids = [n[0] for n in notes]
    wanted = [ids.index(q[2]) for q in queries]
    languages = [q[0] for q in queries]
    return {k: (v[: len(queries)], wanted, languages, v[len(queries) :]) for k, v in scores.items()}


def found(data, threshold, language=None):
    scores, wanted, languages, _ = data
    hits = [
        row[n] >= threshold and (row > row[n]).sum() < FIRST
        for row, n, l in zip(scores, wanted, languages)
        if language in (None, l)
    ]
    return sum(hits), len(hits)


def nothing(data, threshold):
    best = data[3].max(axis=1)
    return int((best < threshold).sum()), len(best)


def percent(pair):
    return f"{100 * pair[0] / pair[1]:5.1f} % ({pair[0]}/{pair[1]})"


def report(name, dev, test):
    best = numpy.sort(dev[3].max(axis=1))
    at = float(best[math.ceil(len(best) * 0.9) - 1]) + 0.0005
    print(f"\n## {name}, threshold {at:.3f} (chosen on dev)")
    for label, data in (("dev ", dev), ("test", test)):
        print(f"{label} first five, no threshold: {percent(found(data, -9))}")
        print(
            f"{label} first five, threshold:    {percent(found(data, at))}"
            f"  de {percent(found(data, at, 'de'))}  en {percent(found(data, at, 'en'))}"
        )
        print(f"{label} nothing recognised:       {percent(nothing(data, at))}")


def main():
    models, pieces = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
    for model in sys.argv[3:]:
        print(f"\n# {model}")
        embed = embedder(models / model)
        dev, test = load(embed, pieces, "dev"), load(embed, pieces, "test")
        for way in dev:
            report(way, dev[way], test[way])
        sys.stdout.flush()


main()
