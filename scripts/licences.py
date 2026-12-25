#!/usr/bin/env python3
"""Collects the licences of every Rust library built into the Windows app.

usage: python3 scripts/licences.py OUTPUT.txt
Also puts the Rust standard library's own list next to it.
"""
import json
import pathlib
import re
import shutil
import subprocess
import sys

TARGET = "x86_64-pc-windows-gnu"
NAMES = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense|ofl)", re.I)


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True).stdout


def texts(folder):
    """Licence files at the top of a package, or in a folder named for them."""
    for path in sorted(folder.iterdir()):
        if NAMES.match(path.name):
            files = sorted(path.iterdir()) if path.is_dir() else [path]
            yield from (f for f in files if f.is_file())
    # Fonts built into the interface library.
    yield from sorted(folder.glob("fonts/*.txt"))


def main():
    tree = run("cargo", "tree", "--locked", "-p", "rust-studio", "--target", TARGET,
               "-e", "normal", "--prefix", "none", "-f", "{p}")
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    data = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))
    packages = sorted(
        (p for p in data["packages"] if p["source"] and (p["name"], "v" + p["version"]) in used),
        key=lambda p: (p["name"], p["version"]),
    )
    bodies, apache, without = {}, [], []
    for p in packages:
        label = f'{p["name"]} {p["version"]}'
        found = list(texts(pathlib.Path(p["manifest_path"]).parent))
        for f in found:
            body = f.read_text("utf-8", "replace").replace("\r\n", "\n").strip()
            bodies.setdefault(body, []).append(label)
        if not found:
            # These offer a choice that includes Apache 2.0, whose text is enough.
            (apache if "Apache-2.0" in p["license"] else without).append(label)
    if apache:
        body = next(b for b in bodies if "Apache License" in b[:200] and "9. Accepting" in b)
        bodies[body] += apache
    # The standard library is part of the program too, and has its own list.
    output = pathlib.Path(sys.argv[1])
    sysroot = pathlib.Path(run("rustc", "--print", "sysroot").strip())
    std = sysroot / "share/doc/rust/COPYRIGHT-library.html"
    shutil.copyfile(std, output.with_name("RUST-STANDARD-LIBRARY.html"))

    out = ["Rust Studio is built with these Rust libraries. Thank you to everyone who made them.\n"]
    for p in packages:
        out.append(f'{p["name"]} {p["version"]}: {p["license"]}  {p["repository"] or ""}'.rstrip())
    line = "=" * 78
    for body, users in bodies.items():
        names = ", ".join(dict.fromkeys(users))
        out.append(f"\n{line}\nUsed by: {names}\n{line}\n\n{body}")
    output.write_text("\n".join(out) + "\n", "utf-8")
    print(f"{len(packages)} libraries, {len(bodies)} licence texts")
    if without:
        sys.exit("No licence text found for: " + ", ".join(without))


main()
