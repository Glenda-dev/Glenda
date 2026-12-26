"""Create an isolated, verified first-boot layer for a networking test."""

import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from console import TARGET, copy_layer, digest, require

BUNDLE = "/etc/ssl/certs/ca-certificates.crt"


def quoted(name):
    path = PurePosixPath(name)
    require(path.is_absolute() and path.as_posix() == name and not name.startswith("//")
            and ".." not in path.parts and name != "/" and not re.search(r'["\\\x00-\x1f]', name),
            f"unsafe guest path: {name!r}")
    return '"' + name + '"'


def prepare_layer(arch, disk: Path, fixture: Path | None, extras: dict[str, Path] | None = None):
    """Clone verified system.ext4 and install only pre-boot configuration.

    The destination must not exist. Extras keep the source executable bit
    with mode normalized to 0755 or 0644 and root ownership. The first-boot
    digest and input identities are returned and saved beside the image.
    Never call this on reboot.
    """
    require(arch in ("aarch64", "riscv64", "x86_64", "loongarch64"), "unsupported target")
    disk = disk.absolute()
    disk.parent.mkdir(parents=True, exist_ok=True)
    require(not disk.exists() and not disk.is_symlink(), f"existing layer: {disk}")
    base = TARGET / "alpine" / arch
    source = base / "system.ext4"
    manifest = json.loads((base / "system/manifest.json").read_text())
    require(manifest["arch"] == arch and digest(source) == manifest["initial_sha256"],
            "system fixture identity mismatch")
    probe = base / "probe"
    built = json.loads((base / "probe-evidence/manifest.json").read_text())
    require(built["arch"] == arch and digest(probe) == built["probe_sha256"], "probe identity")
    config = {"/usr/local/bin/probe": (probe, 0o755)}
    if fixture is not None:
        fixture = fixture.absolute()
        evidence = json.loads((fixture / "manifest.json").read_text())
        require(evidence["arch"] == arch and digest(fixture / "ca-certificates.crt")
                == evidence["bundle_sha256"], "fixture identity")
        config[BUNDLE] = (fixture / "ca-certificates.crt", 0o644)
        config["/etc/resolv.conf"] = (fixture / "resolv.conf", 0o644)
        for suffix in ("", ".wrong", ".bad-index", ".bad-package"):
            config["/etc/apk/repositories" + suffix] = (fixture / ("repositories" + suffix), 0o644)
    for name, host in (extras or {}).items():
        quoted(name)
        require(name not in config and name != "/etc/resolv.conf", "duplicate guest file")
        config[name] = (host.absolute(), 0o755 if host.stat().st_mode & 0o111 else 0o644)
    info = dict(arch=arch, source=manifest["initial_sha256"], volume=manifest["volume"],
                network="N1" if fixture else "N2", files={})
    with tempfile.TemporaryDirectory(dir=disk.parent) as tmp:
        work = Path(tmp)
        candidate = work / "candidate.ext4"
        copy_layer(source, candidate)
        if fixture is None:
            resolver = work / "resolv.conf"
            resolver.write_text("nameserver 10.0.2.3\n")
            config["/etc/resolv.conf"] = (resolver, 0o644)

        def debug(command, write=False):
            args = ["debugfs", *(["-w"] if write else []), "-R", command, candidate]
            return subprocess.run(args, cwd=work, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  check=True).stdout

        if fixture:
            original = debug("cat " + BUNDLE)
            require(original and (fixture / "ca-certificates.crt").read_bytes().startswith(original),
                    "test bundle must preserve the existing roots")
        for number, (name, (host, mode)) in enumerate(config.items()):
            # Stage using short local names. No host path is interpolated into
            # a debugfs command, even when the output path contains spaces.
            staged = work / f"file{number}"
            staged.write_bytes(host.read_bytes())
            staged.chmod(mode)
            dest = quoted(name)
            for parent in reversed(PurePosixPath(name).parents):
                if str(parent) == "/":
                    continue
                directory = quoted(str(parent))
                if not debug("stat " + directory):
                    debug("mkdir " + directory, True)
                require(b"Type: directory" in debug("stat " + directory), f"parent: {parent}")
            old = debug("stat " + dest)
            if old:
                require(b"Type: regular" in old and b"Links: 1 " in old, f"unsafe replacement: {name}")
                debug("rm " + dest, True)
            debug(f"write {staged.name} {dest}", True)
            for field, value in (("mode", f"0100{mode:o}"), ("uid", "0"), ("gid", "0")):
                debug(f"set_inode_field {dest} {field} {value}", True)
            stat = debug("stat " + dest).decode()
            require("Type: regular" in stat and re.search(r"User:\s+0\s+Group:\s+0\s", stat)
                    and re.search(rf"Mode:\s+{mode:04o}\s", stat)
                    and debug("cat " + dest) == staged.read_bytes(), f"disk mismatch: {name}")
            info["files"][name] = dict(sha256=digest(staged), mode=f"{mode:04o}", uid=0, gid=0)
        log = subprocess.check_output(["e2fsck", "-fn", candidate], stderr=subprocess.STDOUT)
        info["initial_sha256"] = digest(candidate)
        disk.with_name(disk.name + ".fsck.log").write_bytes(log)
        disk.with_name(disk.name + ".json").write_text(json.dumps(info, indent=2) + "\n")
        os.link(candidate, disk)
    return info
