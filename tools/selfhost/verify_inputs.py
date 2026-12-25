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
STAGE0 = {"bootstrap/" + arch + "/llgo": arch for arch in ("aarch64", "riscv64", "x86_64")}


def require(ok, msg):
    if not ok:
        raise ValueError(msg)


def digest(path):
    require(stat.S_ISREG(path.lstat().st_mode), "not a regular file: " + str(path))
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def validate(work, commit, source=None, expected=None):
    manifest = work/"manifest.json"
    fingerprint = digest(manifest)
    require(expected is None or fingerprint == expected, "input manifest digest mismatch")
    meta = json.loads(manifest.read_bytes())
    require(meta["format"] == "glenda-selfhost-2" and meta["commit"] == commit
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
    for name, arch in STAGE0.items():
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
    result, count = validate(**vars(parser.parse_args()))
    print(f"Verified {count} dependency files, manifest SHA-256 {result}")
