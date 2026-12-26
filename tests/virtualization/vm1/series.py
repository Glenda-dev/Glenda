"""Audit two fixed-ESP VM1 GMI1 series and emit a path-free comparison."""

import argparse
import hashlib
import json
from pathlib import Path
import re

from check import management, receipts


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(ok, message):
    if not ok:
        raise ValueError(message)


def trial(folder, placement, count):
    raw = (folder / "vm1.json").read_bytes()
    doc = json.loads(raw)
    boots = doc.pop("boots")
    require(count > 0 and doc["reset"] is True and len(boots) == count, "expected complete reset series")
    require(re.fullmatch("[0-9a-f]{64}", doc["esp_sha256"]), "expected --build-once")
    require(sha((folder / "scratch.raw").read_bytes()) == doc["volume"], "volume mismatch")
    require(
        doc["reference_config"] == sha(Path(__file__).with_name("linux-6.18.config").read_bytes()),
        "config reference changed",
    )
    keys = (
        "features",
        "boot_cpus",
        "vcpus",
        "host_mask",
        "hz",
        "dtb",
        "dtb_bytes",
        "leaves",
        "pins_queues",
    )
    expected = {k: boots[0]["runs"][0][k] for k in keys}
    runs = []
    for i, boot in enumerate(boots):
        data = (folder / f"boot-{i}.log").read_bytes()
        require(sha(data) == boot["log_sha256"], f"{placement} {i}: serial mismatch")
        require(
            boot["manager"] == management(data, placement, 4, doc["image"], True) == boots[0]["manager"],
            "manager changed",
        )
        require(boot["host"] == boots[0]["host"], "host artifacts changed")
        require(
            not re.search(rb"GLENDA:FAIL|Kernel panic|KHI fixture|linux-persona", data),
            "mixed or failed boot",
        )
        require(
            data.count(b"GLENDA:STOPPED Vm1") == 1 and data.count(b"retaining EL2") == 1,
            "host lifecycle",
        )
        parts = data.split(b"GLENDA:VM1 system reset 1")
        require(len(parts) == 2, "reset count")
        for j, part in enumerate(parts):
            for marker in (
                b"VM1 Linux /init",
                b"VM1 SMP migrated 0-1-0",
                b"VM1 hotplug off-on ok",
                b"VM1 block flush ok",
                b"VM1 net peer ok",
                b"VM1 console ready",
            ):
                require(part.count(marker) == 1, f"{placement} {i}/{j}: {marker!r}")
            require(part.count(b"VM1 block persisted") == int(i + j > 0), "invalid persistence sequence")
            require((b"VM1 echo glenda-echo" if j else b"VM1 echo reset") in part, "serial response")
            require((b"VM1 poweroff" if j else b"VM1 reboot") in part, "invalid stop reason")
        require(
            min(boot[k] for k in ("tx", "rx", "flush", "written", "read")) >= 2,
            "incomplete peer receipts",
        )
        records = receipts(data, 2)
        require(records == boot["runs"], "run records changed")
        for record in records:
            require({k: record[k] for k in keys} == expected, "unexpected configuration drift")
        runs.extend(records)
    counters = (
        "entries",
        "handoffs",
        "resumes",
        "wfi",
        "wake",
        "on",
        "off",
        "sgi",
        "budget_irq",
        "pins_posted",
        "pins_completed",
        "pins_resets",
        "suspended_scan",
        "pause_charged",
    )
    return dict(
        **doc,
        report_sha256=sha(raw),
        host=boots[0]["host"],
        manager=boots[0]["manager"],
        config=expected,
        uefi_boots=count,
        linux_boots=len(runs),
        resets=count,
        peer_totals={k: sum(b[k] for b in boots) for k in ("tx", "rx", "flush", "read", "written")},
        totals={k: sum(r[k] for r in runs) for k in counters},
        min_pause_ticks=min(r["pause_ticks"] for r in runs),
    )


def compare(kernel, user, rounds):
    k, u = trial(kernel, "kernel", rounds), trial(user, "user", rounds)
    for name in ("image", "initramfs", "config", "reference_config", "qemu", "accelerator", "cpu"):
        require(k[name] == u[name], f"unmatched {name}")
    require(
        k["manager"]["manager_sha256"] != u["manager"]["manager_sha256"],
        "manager deployment not distinct",
    )
    return dict(kernel=k, user=u)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("kernel", type=Path)
    p.add_argument("user", type=Path)
    p.add_argument("--rounds", type=int, default=100)
    args = p.parse_args()
    print(json.dumps(compare(args.kernel, args.user, args.rounds), indent=2))
