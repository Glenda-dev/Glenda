"""Check native release PE files across clean links, epoch changes and overflow."""

import hashlib
import os
from pathlib import Path
import struct
import subprocess as sp
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def link(directory, arch, epoch=None):
    env = dict(os.environ, RUSTFLAGS="")
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    env.pop("SOURCE_DATE_EPOCH", None)
    if epoch is not None:
        env["SOURCE_DATE_EPOCH"] = str(epoch)
    triple = f"{arch}-unknown-uefi"
    proc = sp.run(["cargo", "build", "--frozen", "--release", "-p", "glenda-loader",
                   "--target-dir", directory, "--target", triple],
                  env=env, cwd=ROOT, stderr=sp.PIPE)
    if epoch is not None and epoch > 0xffffffff:
        if not proc.returncode or b"must fit a PE timestamp" not in proc.stderr:
            raise RuntimeError("missing epoch overflow diagnostic")
        return
    proc.check_returncode()
    raw = (directory / triple / "release/glenda-loader.efi").read_bytes()
    offset, = struct.unpack_from("<I", raw, 0x3c)
    signature, machine, _, stamp = struct.unpack_from("<4sHHI", raw, offset)
    if signature != b"PE\0\0" or machine != {"aarch64": 0xaa64, "x86_64": 0x8664}[arch]:
        raise RuntimeError("wrong PE architecture")
    if stamp != (946684800 if epoch is None else epoch):
        raise RuntimeError("incorrect COFF timestamp")
    return raw


def main():
    with tempfile.TemporaryDirectory() as work:
        first, second = Path(work) / "first", Path(work) / "independent"
        for arch in ("aarch64", "x86_64"):
            raw = link(first, arch)
            if link(second, arch) != raw:
                raise RuntimeError(f"{arch} clean links differ")
            link(second, arch, 1700000000)
            link(second, arch, 1 << 32)
            print(arch, hashlib.sha256(raw).hexdigest())


if __name__ == "__main__":
    main()
