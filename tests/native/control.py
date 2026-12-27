"""Recheck the four independent firmware logs for the C8/C11 pressure trial."""
import hashlib
import json
from pathlib import Path
import re
import sys


def audit(root):
    result = json.loads((root / "native.json").read_text())
    machines = {"aarch64": 183, "x86_64": 62, "riscv64": 243, "loongarch64": 258}
    if set(result["boots"]) != machines.keys():
        raise ValueError("incomplete boot matrix")
    for arch, machine in machines.items():
        record = result["boots"][arch]
        log = (root / (arch + ".log")).read_bytes()
        if (hashlib.sha256(log).hexdigest() != record["log_sha256"]
                or record["machine"] != machine or record["status"] != 0
                or not record["interpreter"]):
            raise ValueError(f"{arch} boot or evidence hash mismatch")
        rows = [row for row in log.splitlines()
                if row.startswith((b"GLENDA:CONTROL ", b"GLENDA:SIGNAL ",
                                   b"GLENDA:NATIVE EXIT "))]
        if rows != [
            b"GLENDA:CONTROL pinned=2 transactions=255 denied=5 replay=ok ack=ok retry=ok",
            b"GLENDA:CONTROL join reused",
            b"GLENDA:SIGNAL pid=1 tid=1 sig=10 sender=1",
            b"GLENDA:SIGNAL replay serial=0000000000000001",
            b"GLENDA:SIGNAL pid=1 tid=1 sig=10 sender=1",
            b"GLENDA:SIGNAL replay serial=0000000000000002",
            b"GLENDA:SIGNAL handlers=2 masks=2",
            f"GLENDA:NATIVE EXIT status=0 requests={record['requests']}".encode(),
        ]:
            raise ValueError(f"{arch} incomplete, reordered or duplicate receipt")
        tids = [int(i) for i in re.findall(rb"GLENDA:THREAD exit tid=(\d+) status=0\b", log)]
        if tids != [2, 66]:
            raise ValueError(f"{arch} missing thread slot reuse")
        record.update(thread_exits=tids, signal_serials=[1, 2], pinned=2,
                      loader_transactions=255, rejected_business=5)
    return result


if __name__ == "__main__":
    print(json.dumps(audit(Path(sys.argv[1])), sort_keys=True, indent=2))
