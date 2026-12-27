"""Compare two complete KHI boot reports and verify the SPI64 serial evidence."""
import argparse
import hashlib
import json
import re
from pathlib import Path


def sample(data, kind):
    matches = re.findall(rb"^GLENDA:KHI SPI64 kind=([02]) changes=([1-9]\d*) bells=0 wakes=0\r?$", data, re.M)
    if len(matches) != 1 or data.count(b"GLENDA:KHI SPI64 ") != 1:
        raise ValueError("missing or duplicate SPI 64 evidence")
    got, changes = map(int, matches[0])
    if got != kind or changes % 2:
        raise ValueError("unbalanced or wrong SPI 64 path")
    linked = re.findall(rb"^GLENDA:LINKS root=[1-9]\d* traps=([1-9]\d*) exits=([1-9]\d*) bells=0 wakes=0 lines=(\d+) retired=1 stale=1\r?$", data, re.M)
    if len(linked) != int(kind == 2) or data.count(b"GLENDA:LINKS ") != len(linked):
        raise ValueError("unexpected completion binding")
    for traps, exits, lines in linked:
        if traps != exits or int(lines) != changes:
            raise ValueError("inconsistent completion counters")
    return changes


def compare(direct, linked):
    reference = None
    rows = []
    for directory, kind in ((direct, 0), (linked, 2)):
        report = json.loads((directory / "khi.json").read_text())
        vm, hosted = report["boots"]
        if (vm["boot"], hosted["boot"]) != ("xnu-vm", "xnu-hosted"):
            raise ValueError("expected exactly one pair")
        images = report["images"]
        for boot in (vm, hosted):
            data = (directory / boot["log"]).read_bytes()
            if hashlib.sha256(data).hexdigest() != boot["sha256"]:
                raise ValueError("serial digest mismatch")
            if boot is vm:
                changes = sample(data, kind)
            elif b"GLENDA:KHI SPI64 " in data or b"GLENDA:LINKS " in data:
                raise ValueError("hardware evidence in hosted execution")
            if (not boot["late_block"] or boot["isa_count"] != 4
                    or boot["control"] != vm["control"] or boot["placement"] != vm["placement"]):
                raise ValueError("mismatched workload")
        if (kind == 2) != ("irq_link" in vm) or kind and vm["irq_link"]["changes"] != changes:
            raise ValueError("report does not match observed SPI 64 binding")
        identity = (report["source"], images, vm["control"], vm["placement"],
                    vm["kernel_sha256"], hosted["kernel_sha256"])
        if reference is not None and identity != reference:
            raise ValueError("different guest, kernel, placement or control state")
        reference = identity
        rows.append(dict(kind=kind, changes=changes, vm_log=vm["sha256"], hosted_log=hosted["sha256"]))
    return dict(source=reference[0], images=reference[1], control=reference[2],
                placement=reference[3], kernels=reference[4:], boots=rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("direct", type=Path)
    parser.add_argument("linked", type=Path)
    args = parser.parse_args()
    print(json.dumps(compare(args.direct, args.linked), indent=2))
