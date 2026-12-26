"""Check native.json and the order of the original five IO checkpoints."""
import argparse
import hashlib
import json
from pathlib import Path
import re


def verify(folder, signal=False, reuse=False):
    raw = (folder / "native.json").read_bytes()
    result = json.loads(raw)
    kernels = re.findall(rb"4 ISA\(s\), kernel FatELF SHA-256 ([0-9a-f]{64})",
                         (folder / "build.log").read_bytes())
    if len(kernels) != 1:
        raise RuntimeError("expected one four-slice build")
    result["kernel_sha256"] = kernels[0].decode()
    result["report_sha256"] = hashlib.sha256(raw).hexdigest()
    arches = dict(x86_64=62, aarch64=183, riscv64=243, loongarch64=258)
    if set(result["boots"]) != arches.keys():
        raise RuntimeError("four distinct boots required")
    for arch, machine in arches.items():
        rec = result["boots"][arch]
        log = (folder / (arch + ".log")).read_bytes()
        if (not rec["interpreter"] or rec["machine"] != machine or rec["status"] != 0
                or hashlib.sha256(log).hexdigest() != rec["log_sha256"]):
            raise RuntimeError(f"boot evidence mismatch for {arch}")
        rec["lines"] = lines = {}
        for marker in [
            "IO datagram zero peek trunc",
            "GLENDA:FORK parent=1 child=2",
            "GLENDA:PROCESS exit pid=2 status=27 wait=6912",
            "IO stream waitall 3+3 eof=2 sender reaped",
            "IO select pselect eof invalid",
            "IO pipe rights 100 eof=0 poll invalid",
            f"GLENDA:NATIVE EXIT status=0 requests={rec['requests']}",
        ]:
            match, = re.finditer(re.escape(marker.encode()) + rb"\b", log)
            lines[marker] = log.count(b"\n", 0, match.start()) + 1
        if signal or reuse:
            signal_line, = re.finditer(rb"GLENDA:SIGNAL pid=1 tid=1 sig=10 sender=1\b", log)
            done, = re.finditer(rb"IO select timeout boundary64 EINTR restored", log)
            if not signal_line.end() < done.start() < match.start():
                raise RuntimeError(f"incorrect signal delivery on {arch}")
            rec["signal_line"] = log.count(b"\n", 0, signal_line.start()) + 1
            rec["restored_line"] = log.count(b"\n", 0, done.start()) + 1
        if reuse:
            replaced, = re.finditer(rb"IO poll select dup2 stale generation", log)
            threads = re.findall(rb"GLENDA:THREAD started tid=(\d+)\b", log)
            exits = re.findall(rb"GLENDA:THREAD exit tid=(\d+) status=0\b", log)
            if (threads != exits or len(set(threads)) != 2 or len(threads) != 2
                    or not done.end() < replaced.start() < match.start()):
                raise RuntimeError(f"incomplete replacement checks on {arch}")
            rec["worker_ids"] = list(map(int, threads))
            rec["replacement_line"] = log.count(b"\n", 0, replaced.start()) + 1
        if list(lines.values()) != sorted(set(lines.values())):
            raise RuntimeError(f"incorrect checkpoint order on {arch}")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--signal", action="store_true")
    parser.add_argument("--reuse", action="store_true")
    args = parser.parse_args()
    print(json.dumps(verify(args.folder, args.signal, args.reuse), indent=2, sort_keys=True))
