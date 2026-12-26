#!/usr/bin/env python3
"""Writes cargo-sources.json (vendored crates for flatpak-builder) from Cargo.lock.

    cargo-sources.py Cargo.lock > cargo-sources.json

Standard library only (Python 3.11+), no network: Cargo.lock already holds
the checksum of every crate.
"""
import json
import sys
import tomllib

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
VENDOR = "cargo/vendor"

with open(sys.argv[1], "rb") as f:
    lock = tomllib.load(f)

sources = []
for p in lock["package"]:
    if "source" not in p:
        continue  # a workspace crate
    name, version = p["name"], p["version"]
    if p["source"] != CRATES_IO:
        sys.exit(f"{name} {version}: only crates.io sources are supported")
    dest = f"{VENDOR}/{name}-{version}"
    sources.append({
        "type": "archive",
        "archive-type": "tar-gzip",
        "url": f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
        "sha256": p["checksum"],
        "dest": dest,
    })
    sources.append({
        "type": "inline",
        "contents": json.dumps({"package": p["checksum"], "files": {}}),
        "dest": dest,
        "dest-filename": ".cargo-checksum.json",
    })
sources.append({
    "type": "inline",
    "contents": (
        '[source.crates-io]\nreplace-with = "vendored-sources"\n\n'
        f'[source.vendored-sources]\ndirectory = "{VENDOR}"\n'
    ),
    "dest": "cargo",
    "dest-filename": "config.toml",
})
json.dump(sources, sys.stdout, indent=4)
print()
