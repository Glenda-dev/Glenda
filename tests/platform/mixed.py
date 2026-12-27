"""Check DT MMIO and EFI PCI discovery with an independent PCI boot disk.

Bits 0, 1, and 2 place block, network, and entropy on PCI. Other roles use MMIO.

python3 tests/platform/mixed.py --arch aarch64 --bundle DIR --report arm.json
"""

import argparse
import hashlib
import json
import re
from pathlib import Path
from relocate import PCI_POSITIONS, check, relocated, run, verify_resources

NAMES = ("blk", "net", "rng")
ARCHES = ("aarch64", "riscv64")
ERROR = "ambiguous VirtIO MMIO and PCI device"


CASES = tuple(map(str, range(8))) + tuple("duplicate-" + role for role in NAMES)


def layout(arch, layer, extra, mask):
    if extra and mask == 2:
        return relocated(arch, layer) + [
            "-netdev",
            "user,id=dup",
            "-device",
            f"virtio-net-pci,addr={PCI_POSITIONS[1]:#x},netdev=dup,romfile=,disable-legacy=on,mac=52:54:00:12:34:57",
        ]
    if extra and mask == 4:
        return relocated(arch, layer) + [
            "-object",
            "rng-random,id=dup,filename=/dev/urandom",
            "-device",
            f"virtio-rng-pci,addr={PCI_POSITIONS[2]:#x},rng=dup,disable-legacy=on",
        ]
    args = relocated(arch, layer, extra)
    targets = set()
    for i, arg in enumerate(args):
        if arg != "-device":
            continue
        parts = args[i + 1].split(",")
        role = NAMES.index(parts[0].split("-")[1])
        if not mask & (1 << role):
            continue
        if extra and "drive=extra" not in parts:
            continue
        targets.add(role)
        parts[0] = f"virtio-{NAMES[role]}-pci"
        parts = [p for p in parts if not p.startswith("bus=")]
        parts += ["disable-legacy=on", f"addr={PCI_POSITIONS[role]:#x}"]
        if role == 1:
            parts.append("romfile=")
        args[i + 1] = ",".join(parts)
    check(sum(1 << i for i in targets) == mask, "incomplete PCI layout")
    return args


def unique_fields(items):
    result = dict(items)
    check(len(result) == len(items), "duplicate report field")
    return result


def image_digest(path):
    with path.open("rb") as fp:
        return hashlib.file_digest(fp, "sha256").hexdigest()


def replay(path, arch=None, image=None):
    report = json.loads(path.read_text(), object_pairs_hook=unique_fields)
    check(
        isinstance(report, dict) and set(report) == {"arch", "image_sha256", "cases"},
        "invalid report",
    )
    actual = report["arch"]
    check(actual in ARCHES and arch in (None, actual), "unexpected architecture")
    digest = report["image_sha256"]
    check(isinstance(digest, str) and re.fullmatch("[0-9a-f]{64}", digest), "invalid image digest")
    if image is not None:
        check(image_digest(image) == digest, "image digest mismatch")
    cases = report["cases"]
    check(isinstance(cases, dict) and set(cases) == set(CASES), "incomplete case matrix")
    for name, result in cases.items():
        if name.startswith("duplicate-"):
            check(result == ERROR, "missing cross-bus rejection")
            continue
        check(
            isinstance(result, dict) and set(result) == {"ssh", "ext4_readback", "events"},
            "invalid trial",
        )
        check(
            result["ssh"] is True and result["ext4_readback"] is True,
            "missing SSH or ext4 evidence",
        )
        lines = result["events"]
        check(
            isinstance(lines, list) and all(isinstance(line, str) for line in lines),
            "invalid boot events",
        )
        verify_resources(actual, lines, int(name))
    return actual


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=ARCHES)
    parser.add_argument(
        "--replay", type=Path, help="validate a complete report, optionally with --image"
    )
    parser.add_argument("--bundle", type=Path)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--ssh", type=Path)
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--report", type=Path)
    parser.add_argument("--case", choices=CASES)
    opts = parser.parse_args()
    if opts.replay:
        if opts.case or opts.report or opts.dry_run or opts.root or opts.ssh or opts.bundle:
            parser.error("--replay takes only --arch and --image")
        try:
            arch = replay(opts.replay, opts.arch, opts.image)
        except (OSError, ValueError, RuntimeError) as e:
            parser.error(str(e))
        print(
            arch,
            "8 layouts and 3 rejections verified",
            "with image" if opts.image else "from report",
        )
        return
    if not opts.arch:
        parser.error("select --arch for a live run or dry run")
    if opts.report and (opts.case or opts.dry_run):
        parser.error("--report requires a complete live run")
    opts.bundle = opts.bundle or Path.cwd()
    results = {}
    for case in [opts.case] if opts.case else CASES:
        duplicate = case.startswith("duplicate-")
        mask = 1 << NAMES.index(case[10:]) if duplicate else int(case)
        print(opts.arch, "case", case, flush=True)

        def build(arch, layer, extra, mask=mask):
            return layout(arch, layer, extra, mask)

        events = run(opts, opts.arch, duplicate, build, ERROR, mask)
        if opts.dry_run:
            continue
        if duplicate:
            results[case] = ERROR
        else:
            results[case] = dict(events=events, ssh=True, ext4_readback=True)
    if opts.report and not opts.dry_run:
        digest = image_digest(opts.image or opts.bundle / "glenda.img")
        with opts.report.open("x") as fp:
            json.dump(
                dict(arch=opts.arch, image_sha256=digest, cases=results),
                fp,
                indent=2,
                sort_keys=True,
            )
            fp.write("\n")


if __name__ == "__main__":
    main()
