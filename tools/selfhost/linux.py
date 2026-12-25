#!/usr/bin/env python3
"""Stage only the upstream Linux source archive for the optional guest build."""
import argparse
import hashlib
from pathlib import Path
import subprocess
import tempfile

OUTPUT = Path(__file__).resolve().parents[2] / "target/linux-inputs"
ARCHIVE = "linux-6.12.tar.xz"
# https://cdn.kernel.org/pub/linux/kernel/v6.x/sha256sums.asc
SHA256 = "b1a2562be56e42afb3f8489d4c2a7ac472ac23098f1ef1c1e40da601f54625eb"


def verify(path):
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != SHA256:
            raise SystemExit("Linux source SHA-256 mismatch")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="verify only")
    args = parser.parse_args()
    archive = OUTPUT / ARCHIVE
    OUTPUT.mkdir(parents=True, exist_ok=True)
    if OUTPUT.is_symlink() or archive.is_symlink() or set(OUTPUT.iterdir()) - {archive}:
        raise SystemExit("unexpected Linux input directory contents")
    if archive.exists():
        verify(archive)
    elif args.offline:
        raise SystemExit("missing Linux archive")
    else:
        with tempfile.TemporaryDirectory(dir=OUTPUT.parent) as tmp:
            stage = Path(tmp) / ARCHIVE
            subprocess.run(["curl", "--fail", "--show-error", "--silent", "--location",
                            "--proto", "=https", "--retry", "3", "--connect-timeout", "30",
                            "--output", stage, f"https://cdn.kernel.org/pub/linux/kernel/v6.x/{ARCHIVE}"],
                           check=True)
            verify(stage)
            stage.rename(archive)
    print(SHA256, ARCHIVE)


if __name__ == "__main__":
    main()
