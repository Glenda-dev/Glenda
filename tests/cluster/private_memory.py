"""Check private GMG1 contents independently on the two stopped execution roots."""

import re

from evidence import require, valid_id


LENGTHS = (2359296, 16777216)
FRAGMENT = 44 * 4096
REGION = re.compile(rb"GLENDA:APP private node=(\d+) region=(\d+) bytes=(\d+)")
RECEIPT = re.compile(rb"GLENDA:MOVE private node=(\d+) sub=(\d+) op=(\d+):(\d+) "
                     rb"mode=(\d+) parts=(\d+) bytes=(\d+) sha256=([0-9a-f]{64})(?=\r?\n|\Z)")


def check_lanes(final, mode, parts):
    for node, info in final.items():
        for key, row in info["lanes"].items():
            writes = reads = 0
            if mode != 1 and key.endswith(".1"):
                writes = reads = 1  # The mandatory vector on every business QP.
                if {node, key[0]} == {"1", "2"}:
                    # One file attachment in each direction. A posts WRITE,
                    # while the target B posts READ to pull from the source.
                    if mode == 2:
                        writes += 1 + (parts if node == "1" else 0)
                    if mode == 3:
                        reads += 1 + (parts if node == "2" else 0)
            require((row["write"], row["read"]) == (writes, reads),
                    f"unexpected private transfer count {node}/{key}")


def verify(a, b, variant, mode):
    require(mode in (1, 2, 3), "unsupported private transfer mode")
    copies = []
    for node, raw in enumerate((a, b), 1):
        require(b"GLENDA:APP joined" not in raw and b"GLENDA:MOVE mappings joined" not in raw
                and b"app=true" not in raw and b"GLENDA:FABRIC memory ET_REL" not in raw,
                "shared application backing in private trial")
        require([tuple(map(int, row)) for row in REGION.findall(raw)] ==
                [(node, i, n) for i, n in enumerate(LENGTHS, 1)], "missing private region or partial copy")
        records = list(RECEIPT.finditer(raw))
        require(len(records) == raw.count(b"GLENDA:MOVE private node=") == len(LENGTHS),
                "wrong backing receipt count")
        regions = list(REGION.finditer(raw))
        current = []
        for index, (match, length) in enumerate(zip(records, LENGTHS, strict=True), 1):
            row = match.groups()
            issuer, sub, boot, op, actual, parts, n = map(int, row[:-1])
            require(issuer == node and sub == index and boot > 0 and op == (1 << 58) + index
                    and actual == mode and n == length and parts == (n + FRAGMENT - 1) // FRAGMENT
                    and valid_id(row[-1].decode()),
                    "changed private mapping or chunk count")
            require(regions[index - 1].end() < match.start() and
                    (index == len(records) or match.end() < regions[index].start()),
                    "out-of-order private materialization")
            current.append(dict(op=[boot, op], bytes=n, parts=parts, sha256=row[-1].decode()))
        copies.append(current)
    require(copies[0] == copies[1], "mixed operations or unequal private contents")
    require(a.count(f"GLENDA:MOVE private copied bytes={sum(LENGTHS)} entries=2 mode={mode}".encode()) == 1,
            "missing full copy acknowledgment")
    require(a.index(b"GLENDA:APP stopped") < a.index(b"GLENDA:APP private node=1")
            < a.rindex(b"GLENDA:MOVE private node=1")
            < a.index(b"GLENDA:MOVE private copied") < a.index(b"GLENDA:MOVE decided")
            and b.rindex(b"GLENDA:MOVE private node=2") < b.index(b"GLENDA:MOVE staged stopped")
            < b.index(b"GLENDA:APP resumed"), "private copy outside stopped interval")
    return dict(variant=variant, pid=2, tid=2, run_gen=2, mode=mode, copied=sum(LENGTHS),
                fragments=sum(row["parts"] for row in copies[0]), regions=copies[0], exits=1, reads=1)
