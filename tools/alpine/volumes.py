"""One-shot, host-managed Alpine trial. Only active.json selects a generation."""

import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess

TARGET = Path(__file__).resolve().parents[2] / "target"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def new_directory(directory):
    directory = Path(directory).absolute()
    require(directory.is_relative_to(TARGET) and directory != TARGET and
            directory.resolve() == directory, "expected fresh directory under target")
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    sync(directory.parent)
    return directory


def sync(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def regular(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid() and info.st_nlink == 1,
            "expected owned private volume file")
    return info.st_dev, info.st_ino


def clone(source, dest, expected):
    require(not os.path.lexists(dest), "existing volume")
    subprocess.run(["cp", "--reflink=auto", "--sparse=always", source, dest], check=True)
    require(regular(source) != regular(dest) and digest(dest) == expected, "bad volume clone")


def private_directory(root):
    root = Path(root).absolute()
    require(root.is_relative_to(TARGET) and root != TARGET and root.resolve() == root and
            root.stat().st_uid == os.getuid() and stat.S_IMODE(root.stat().st_mode) == 0o700,
            "unsafe volume directory")
    return root


def selected(root, arch, source):
    """Read only the committed selector. Leftover files are never candidates."""
    root = private_directory(root)
    regular(root / "active.json")
    record = json.loads((root / "active.json").read_text())
    require(record["arch"] == arch and record["source"] == source and
            (record["volume"] == "original.ext4" or
             root.name == "install" and record["volume"] == "trial.ext4"), "bad selector")
    path = root / record["volume"]
    regular(path)
    require(stat.S_IMODE(path.stat().st_mode) == 0o400 and
            digest(path) == record["sha256"], "changed active generation")
    return record


class Volume:
    """One private directory, one candidate, one decision. Never resume a writer."""

    def __init__(self, directory, arch, disk, layer):
        self.root = private_directory(directory)
        require(arch in ("riscv64", "aarch64", "x86_64", "loongarch64") and layer["arch"] == arch and
                layer["network"] == "N1", "incorrect layer")
        self.arch = arch
        self.base = TARGET / "alpine" / arch / "system.ext4"
        self.disk = Path(disk).absolute()
        require(self.disk in (self.root / "trial.ext4", self.root / "quarantine.ext4"),
                "foreign candidate")
        self.identity = regular(self.disk)
        self.metadata = self.disk.with_name(self.disk.name + ".json")
        regular(self.metadata)
        self.metadata_sha = digest(self.metadata)
        self.source = layer["source"]
        self.initial = layer["initial_sha256"]
        require(digest(self.base) == self.source and digest(self.disk) == self.initial and
                json.loads(self.metadata.read_text()) == layer,
                "changed initial layer")
        self.original = self.root / "original.ext4"
        self.active = self.root / "active.json"
        self.closed = False
        require(not os.path.lexists(self.active), "existing selector")
        clone(self.disk, self.original, self.initial)
        self.original.chmod(0o400)
        self.previous = self._commit(self.original, self.initial)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        if not self.closed:
            self.reject()

    def _commit(self, path, sha):
        record = dict(arch=self.arch, source=self.source, volume=path.name, sha256=sha)
        sync(path)
        pending = self.root / "active.pending"
        with pending.open("x") as stream:
            json.dump(record, stream)
            stream.flush()
            os.fsync(stream.fileno())
        sync(self.root)
        os.replace(pending, self.active)
        sync(self.root)
        return record

    def selected(self):
        return selected(self.root, self.arch, self.source)

    def checkout(self):
        record = self.selected()
        dest = self.root / "checkout.ext4"
        clone(self.root / record["volume"], dest, record["sha256"])
        dest.chmod(0o600)
        return dest

    def _close(self):
        require(not self.closed, "trial already closed")
        self.closed = True
        require(regular(self.disk) == self.identity, "candidate replaced")
        self.disk.chmod(0o400)
        require(self.selected() == self.previous and digest(self.base) == self.source and
                digest(self.metadata) == self.metadata_sha,
                "initial selector or source changed")

    def reject(self):
        self._close()
        return dict(decision="denied", active=self.previous, candidate=digest(self.disk))

    def publish(self, evidence, image, manifest):
        """Only the live N1 install auditor calls this after all guest checks."""
        self._close()
        require(self.disk.name == "trial.ext4" and self.root.name == "install",
                "not an install candidate")
        require(evidence["layer"] == json.loads(self.metadata.read_text())
                and evidence["layer"]["initial_sha256"] == self.initial and
                evidence["state"] == evidence["restart"] and
                evidence["before"] != evidence["state"]["database"] and
                evidence["apk_status"] == 0 and
                evidence["state"]["versions"] == {"file": "5.48-r0", "libmagic": "5.48-r0"} and
                f"interpreter /lib/ld-musl-{self.arch}.so.1" in evidence["state"]["identification"] and
                evidence["fixture"]["events_sha256"] == digest(self.root / "mirror/events.jsonl"),
                "unverified installation")
        for disk, sha in ((self.original, evidence["before"]),
                          (self.disk, evidence["state"]["database"])):
            db = subprocess.check_output(["debugfs", "-R", "cat /lib/apk/db/installed", disk],
                                         stderr=subprocess.PIPE)
            require(db and hashlib.sha256(db).hexdigest() == sha, "incorrect package database")
        expected = self.initial
        for name in ("first", "restart"):
            folder = self.root / name
            boot = evidence["boots"][name]
            launch = json.loads((folder / "launch.json").read_text())
            result = json.loads((folder / "result.json").read_text())
            require(launch["arch"] == self.arch and launch["image"] == image and
                    launch["manifest"] == manifest and launch["layer"] == expected and
                    boot["input_layer"] == expected and boot["result"] == result and
                    result["returncode"] == 0 and result["serial"] == digest(folder / "serial.log")
                    and boot["fsck"] == digest(folder / "fsck.log") and
                    boot["wire"]["sha256"] == digest(folder / "wire.pcap"), "invalid boot chain")
            expected = result["layer"]
        require(expected != self.initial and digest(self.disk) == expected, "changed candidate")
        subprocess.run(["e2fsck", "-fn", self.disk], check=True, stdout=subprocess.PIPE,
                       stderr=subprocess.STDOUT)
        record = self._commit(self.disk, expected)
        require(self.selected() == record, "selector readback failed")
        return dict(decision="published", active=record, previous=self.previous)
