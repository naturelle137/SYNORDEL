#!/usr/bin/env python3
"""Prints the licence texts of all crates and fonts that a release contains."""

import json
import pathlib
import subprocess

NAMES = ("license", "licence", "copying", "copyright", "notice", "unlicense")

root = pathlib.Path(__file__).resolve().parent.parent
metadata = json.loads(
    subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=root
    )
)
works = []
for package in metadata["packages"]:
    if package["source"] is None or package["name"].startswith("windows"):
        continue
    folder = pathlib.Path(package["manifest_path"]).parent
    texts = sorted(
        path
        for path in folder.iterdir()
        if path.is_file() and path.name.lower().startswith(NAMES)
    )
    title = f"{package['name']} {package['version']}"
    works.append((title, package["license"], package["repository"], texts))
for folder in sorted((root / "brand/fonts").iterdir()):
    works.append((f"Font {folder.name}", "OFL-1.1", None, [folder / "OFL.txt"]))
# The Rust standard library is part of every program.
rust = root / "components/settings-view/licences/rust.txt"
works.append(("Rust standard library", "MIT OR Apache-2.0", None, [rust]))

print("Synordel contains or was made with the following works of others.\n")
for title, licence, repository, _ in works:
    print(f"- {title}: {licence}" + (f", {repository}" if repository else ""))
seen = {}
for title, licence, _, texts in works:
    print(f"\n{'=' * 78}\n{title}: {licence}\n{'=' * 78}\n")
    if not texts:
        print("The package contains no licence text; see the licence named above.")
    for path in texts:
        text = path.read_text(encoding="utf-8", errors="replace").strip()
        if text in seen:
            print(f"[{path.name}: same text as for {seen[text]}]\n")
        else:
            seen[text] = title
            print(text + "\n")
