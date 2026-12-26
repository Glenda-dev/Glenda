"""Correlate the two authenticated mount owners and an offline ext4 image."""

import hashlib
import os
import re
import subprocess


def verify(logs):
    a = re.findall(rb"GLENDA:HANDLES A frozen inode=(\d+) orphan=(\d+) pages=(\d+) fds=4 descriptions=3\b", logs[1])
    b = re.findall(rb"GLENDA:HANDLES B inode=(\d+) new=(\d+) orphan=(\d+) cold=(\d+) "
                   rb"lock=conflict-retained-released alias=16 orphan-released=1\b", logs[2])
    if len(a) != 1 or len(b) != 1:
        raise RuntimeError("missing or duplicate open-description evidence")
    old, orphan, resident = map(int, a[0])
    adopted, new, held, cold = map(int, b[0])
    if (old, orphan) != (adopted, held) or len({old, new, orphan}) != 3 or min(old, new, orphan) < 12:
        raise RuntimeError("lost the original, replacement or orphan identity")
    if not 0 < resident <= 2048 or cold != 1:
        raise RuntimeError("invalid working set or first data-page miss")
    gate = re.findall(rb"GLENDA:REVIEW gate=(\d+) reports=2 passes=2 local-services=1 leader=[23] stable=true observed-by=B", logs[1])
    seen = re.findall(rb"GLENDA:REVIEW B observed gate=(\d+) source=(\d+) decision=settled pending=0 version=([1-9]\d*)", logs[2])
    boot = re.findall(rb"GLENDA:NODE online id=1 boot=(\d+) ", logs[1])
    if len(gate) != 1 or len(seen) != 1 or seen[0][:2] != (gate[0], gate[0]) or set(boot) != set(gate):
        raise RuntimeError("missing confirmed shutdown decision for this source boot")
    ordered = {
        1: [b"GLENDA:HANDLES A frozen", f"old-flush=denied inode={old} offset=8".encode(),
            b"GLENDA:REVIEW gate=", b"GLENDA:NODE completed id=1 workload=handles"],
        2: [b"GLENDA:HANDOFF B active mount=8 volume=42 waiting-for-A",
            b"GLENDA:REVIEW B observed gate=", b"GLENDA:HANDOFF B old-result mount=8 volume=42", b"GLENDA:HANDLES B inode=",
            f"read-write-sync-reopen inode={old} offset=16".encode(), b"GLENDA:NODE completed id=2 workload=handles"],
        3: [b"GLENDA:HANDOFF C writer=B volume=42 mount=8"],
    }
    for node, markers in ordered.items():
        pos = 0
        for marker in markers:
            if logs[node].count(marker) != 1:
                raise RuntimeError(f"missing or duplicate {marker!r} on {node}")
            at = logs[node].find(marker, pos)
            if at < 0:
                raise RuntimeError(f"missing or out-of-order {marker!r} on {node}")
            pos = at + len(marker)
    return dict(gate=int(gate[0]), review_version=int(seen[0][2]), inode=old, replacement=new, orphan=orphan, pages_a=resident, first_read_pages=cold,
                aliases=[70, 71], independent=72, unlinked=73, lock_released_on_last_alias=True)


def check_disk(path, handoff, report):
    def debug(command):
        return subprocess.check_output(["debugfs", "-R", command, str(path)],
                                       env={**os.environ, "LC_ALL": "C"}, stderr=subprocess.DEVNULL)

    log = bytearray()
    for key, name in (("inode", "renamed"), ("replacement", "handoff")):
        stat = debug(f"stat /{name}")
        log.extend(stat)
        if not stat.startswith(f"Inode: {handoff[key]} ".encode()):
            raise RuntimeError("postflight inode identity mismatch")
    orphan = handoff["orphan"]
    unused = debug(f"testi <{orphan}>")
    log.extend(unused)
    if unused.strip() != f"Inode {orphan} is not in use".encode() or debug("stat /deleted"):
        raise RuntimeError("deleted inode still reachable or allocated")
    new = debug("cat /handoff")
    old = debug("cat /renamed")
    if old != b"Glenda-AGlenda-B" + b"a" * (4096 - 16) or new != b"Glenda-new":
        raise RuntimeError("ext4 renamed file or same-name replacement changed")
    (report / "handles.debugfs").write_bytes(log)
    (report / "renamed.bin").write_bytes(old)
    (report / "replacement.bin").write_bytes(new)
    return hashlib.sha256(old).hexdigest()
