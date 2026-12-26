#!/usr/bin/env python3
"""Recheck the complete dependency inventory before building any guest code."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat

LOCKS = {"Cargo.lock", "services/network/network/Cargo.lock", "go.mod", "go.sum"}
ARCHES = {"aarch64": "arm64", "riscv64": "riscv64", "x86_64": "amd64"}
FOUR_ARCHES = {**ARCHES, "loongarch64": "loong64"}
STAGE0 = {"bootstrap/" + arch + "/llgo": arch for arch in ARCHES}


def require(ok, msg):
    if not ok:
        raise ValueError(msg)


def digest(path):
    require(stat.S_ISREG(path.lstat().st_mode), "not a regular file: " + str(path))
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def validate(work, commit, source=None, expected=None, *, four_targets=False):
    manifest = work/"manifest.json"
    fingerprint = digest(manifest)
    require(expected is None or fingerprint == expected, "input manifest digest mismatch")
    meta = json.loads(manifest.read_bytes())
    arches = FOUR_ARCHES if four_targets else ARCHES
    require(meta["format"] == ("glenda-selfhost-3" if four_targets else "glenda-selfhost-2") and meta["commit"] == commit
            and re.fullmatch("[0-9a-f]{40}", commit), "wrong self-hosting input revision")
    require(set(meta["locks"]) == LOCKS, "unexpected lockfile set")
    if source is not None:
        for name, expected_lock in meta["locks"].items():
            require(digest(source/name) == expected_lock, "dependency lock mismatch: " + name)
    inventory = work/"files.jsonl"
    require(digest(inventory) == meta["files_sha256"], "input inventory mismatch")
    files = {}
    with inventory.open() as stream:
        for line in stream:
            row = json.loads(line)
            name = row["path"]
            require(name not in files, "duplicate inventory path")
            files[name] = row
    total = len(files)
    require(set(meta["llgo"]["builds"]) == arches.keys(), "unexpected stage0 builders")
    if four_targets:
        sources = meta["rust"]["rust_src"]
        require(set(sources) == arches.keys() and len({(r["version"], r["lock_sha256"]) for r in sources.values()}) == 1,
                "inconsistent rust-src inputs")
    compilers = {"bootstrap/" + arch + "/llgo" for arch in arches}
    require({path for path in files if path.startswith("bootstrap/") and path.endswith("/llgo")} == compilers,
            "unexpected compiler inventory")
    for arch, goarch in arches.items():
        name = "bootstrap/" + arch + "/llgo"
        if four_targets:
            build = meta["llgo"]["builds"][arch]
            require(build["goarch"] == goarch and build["goos"] == "linux" and build["cgo_enabled"] is False,
                    "unexpected LLGo target: " + arch)
        require(name in files and files[name]["sha256"] == meta["llgo"]["builds"][arch]["sha256"],
                "LLGo compiler digest mismatch: " + arch)
    # Traverse actual directories. Never open a path supplied by an inventory
    # row, even before it has been checked for aliases or traversal.
    directories = [work/"vendor", work/"bootstrap"]
    while directories:
        folder = directories.pop()
        require(stat.S_ISDIR(folder.lstat().st_mode), "invalid dependency directory")
        with os.scandir(folder) as entries:
            for entry in entries:
                path = Path(entry.path)
                if entry.is_dir(follow_symlinks=False):
                    directories.append(path)
                    continue
                name = path.relative_to(work).as_posix()
                require(name in files, "unlisted input: " + name)
                row = files.pop(name)
                info = entry.stat(follow_symlinks=False)
                require(stat.S_ISREG(info.st_mode) and info.st_size == row["bytes"]
                        and oct(stat.S_IMODE(info.st_mode)) == row["mode"]
                        and digest(path) == row["sha256"], "changed input: " + name)
    require(not files, "missing or invalid dependency path")
    return fingerprint, total


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("commit")
    parser.add_argument("--source", type=Path, help="checkout whose lockfiles must match")
    parser.add_argument("--sha256", dest="expected", help="trusted manifest digest")
    parser.add_argument("--four-targets", action="store_true", help="require the four-builder input format")
    result, count = validate(**vars(parser.parse_args()))
    print(f"Verified {count} dependency files, manifest SHA-256 {result}")
